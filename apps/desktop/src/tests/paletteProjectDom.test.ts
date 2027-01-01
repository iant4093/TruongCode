// @vitest-environment jsdom
import { act, createElement, type ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
import { effectiveKeymap } from '../lib/keymap';
import { quickArchiveOwner } from '../lib/quickSwitch';
import { partialArchiveHistory } from '../lib/paletteProject';
import { CommandPalette } from '../components/CommandPalette';
import { SESSION_STATE_STORAGE_KEY } from '../lib/sessionState';
import { NOW, MESSAGE_ID, session, snapshot, userMessage } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const here = 'C:/work/app';
const other = 'D:/work/app';
const rows = ['Local', 'Visible', 'Muted', 'Archived', 'Hidden', 'Deleting'].map((title, i) => ({
  ...session({ id: String(10000000 + i) + '-1111-4111-8111-111111111111', title, updated_at: NOW - i }),
  workspace_path: i ? other : here,
}));
const local = rows[0]!;
const visible = rows[1]!;
const muted = rows[2]!;
const projects = [here, other].map((path, i) => ({
  path, name: 'app', isCurrent: !i, sessionCount: i ? 5 : 1, updatedAt: NOW,
}));
const groups = projects.map((p) => ({ path: p.path, name: p.name, session_count: p.sessionCount, updated_at: NOW }));
const source = { workspace_path: here, projects: groups, sessions: [local] };
const remote = { workspace_path: here, projects: [groups[1]!], sessions: rows.slice(1) };
const inventory = {
  board: { workspacePath: here, sessions: [local], activeSession: local }, source, loading: false, error: false,
  hidden: [rows[4]!.id], archived: [rows[3]!.id], pending: [rows[5]!.id],
};
const open = vi.fn();
const pick = vi.fn();
const close = vi.fn();
const files = vi.fn(async () => []);
const input = () => host.querySelector<HTMLInputElement>('.palette-search-input')!;
const active = () => document.getElementById(input().getAttribute('aria-activedescendant') ?? '');
const titles = () => [...host.querySelectorAll('.palette-session-row .palette-row-label')].map((e) => e.textContent);
const key = (key: string, init?: KeyboardEventInit, el: EventTarget = input()) => act(async () => {
  el.dispatchEvent(new KeyboardEvent('keydown', { key, ...init, bubbles: true, cancelable: true }));
});
const type = (text: string) => act(async () => {
  const field = input();
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set?.call(field, text);
  field.dispatchEvent(new Event('input', { bubbles: true }));
});
const click = (target: string) => act(async () => host.querySelector<HTMLElement>(target)!.click());
const render = (extra?: Partial<ComponentProps<typeof CommandPalette>>) => act(async () => root.render(
  createElement(CommandPalette, {
    projects, sessions: [local], commands: [], inventory, onPickProjectChat: pick, mode: 'quick',
    onOpenProject: open, onOpenFile: vi.fn(), onCommand: vi.fn(), onOpenSession: vi.fn(),
    onDismiss: close, searchFiles: files, ...extra,
  }),
));
const drill = async () => {
  await key('ArrowDown');
  await key('Enter', { altKey: true });
};

let host: HTMLDivElement;
let root: Root;
const original = HTMLElement.prototype.scrollIntoView;
beforeEach(() => {
  vi.useFakeTimers({ toFake: ['Date', 'setTimeout', 'clearTimeout'] });
  vi.setSystemTime(NOW);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  HTMLElement.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  vi.clearAllMocks();
  invoke.mockReset().mockResolvedValue(remote);
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  HTMLElement.prototype.scrollIntoView = original;
  localStorage.clear();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  expect(invoke.mock.calls.filter(([command]) => [
    'search_sessions', 'new_session', 'load_session', 'begin_new_thread', 'send_prompt', 'open_workspace',
  ].includes(command))).toEqual([]);
});

const scopeTab = (label: string) => host.querySelector<HTMLButtonElement>('#quick-switch-' + label)!;
const chooseScope = (label: string) => click('#quick-switch-' + label);
const selectedScope = () => host.querySelector<HTMLElement>('.quick-switch-tabs [aria-selected=true]')?.textContent;

describe('Visible duplicate session labels', () => {
  const title = 'خطة العمل';
  const folder = 'D:/private/second/app';
  const twin = { ...local, title };
  const distant = { ...visible, title, workspace_path: folder };
  const sessionRows = () => [...host.querySelectorAll<HTMLElement>('.palette-session-row')];
  const info = (alias = 'app') => {
    const sessions = [twin, distant];
    const remoteGroup = { ...groups[1]!, path: folder, session_count: 1 };
    const source = { ...inventory.source, projects: [groups[0]!, remoteGroup], sessions };
    return {
      sessions, projects: [projects[0]!, { ...projects[1]!, path: folder, name: alias }],
      inventory: { ...inventory, source, board: { ...inventory.board, sessions: [twin], activeSession: twin } },
    };
  };

  it('uses a confirmed local name or one parent folder without changing the target', async () => {
    const props = info('Remote beta');
    await render(props);
    await chooseScope('sessions');
    const [near, far] = sessionRows();
    expect(titles()).toEqual([title, title]);
    expect(near?.getAttribute('aria-label')).toContain('app');
    expect(far?.getAttribute('aria-label')).toContain('Remote beta');
    expect(far?.getAttribute('aria-label')).not.toContain('private');
    expect(far?.textContent).toContain('Remote beta');
    expect(far?.title).toContain(folder);
    expect(far?.querySelector('.palette-row-label')?.getAttribute('dir')).toBe('auto');
    expect(host.querySelector('.palette-session-id')).toBeNull();
    const unnamed = info();
    await render(unnamed);
    const visible = sessionRows();
    expect(visible[0]?.textContent).toContain('work / app');
    expect(visible[1]?.textContent).toContain('second / app');
    expect(visible[1]?.textContent).not.toContain('private');
    expect(visible[1]?.querySelector('bdi')?.textContent).toBe('second / app');
    expect(visible[1]?.getAttribute('aria-label')).toContain('second / app');
    await key('ArrowDown');
    await key('Enter');
    expect(pick).toHaveBeenCalledExactlyOnceWith(distant, unnamed.inventory.source);
  });

  it.each(['quick', 'all'] as const)('adds distinct short IDs only to current same-folder duplicates in %s', async mode => {
    const changed = { ...muted, title, id: distant.id.slice(0, -1) + '2', workspace_path: folder };
    const props = { ...info(), mode, sessions: [distant, changed, local] };
    await render(props);
    expect(titles()).toEqual([local.title, title, title]);
    const [unique, first, second] = sessionRows();
    expect(first?.querySelector('.palette-session-id')?.textContent).toContain('11111111');
    expect(second?.querySelector('.palette-session-id')?.textContent).toContain('11111112');
    expect(first?.getAttribute('aria-label')).not.toBe(second?.getAttribute('aria-label'));
    expect(first?.title).toContain('11111111');
    expect(second?.title).toContain('11111112');
    expect(unique?.querySelector('.palette-session-id')).toBeNull();
    expect(unique?.hasAttribute('aria-label')).toBe(false);
    const renamed = { ...changed, title: 'New title' };
    await render({ ...props, sessions: [distant, renamed, local] });
    expect(host.querySelector('.palette-session-id')).toBeNull();
    expect(titles()).toContain('New title');
    localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ hidden: [changed.id] }));
    act(() => window.dispatchEvent(new Event('focus')));
    await render(props);
    expect(titles()).toEqual([local.title, title]);
    expect(host.querySelector('.palette-session-id')).toBeNull();
    expect(sessionRows()[1]?.hasAttribute('aria-label')).toBe(false);
  });

  it('keeps unconfirmed names, control characters and absolute alias paths out of duplicate metadata', async () => {
    for (const alias of ['D:/private/second/app', 'Bad\u202ename', 'Unconfirmed']) {
      const props = info(alias);
      if (alias === 'Unconfirmed') props.inventory.source.projects.pop();
      await render(props);
      const [near, far] = sessionRows();
      expect(near?.getAttribute('aria-label')).not.toBe(far?.getAttribute('aria-label'));
      expect(far?.textContent).not.toContain(alias);
      expect(far?.getAttribute('aria-label')).not.toContain(alias);
      expect(far?.getAttribute('aria-label')).not.toContain('private');
    }
  });

  it('keeps a visible ID when two valid project aliases differ only past the clipped prefix', async () => {
    const base = 'Engineering west managed projects shard secondary phase ';
    const props = info(base + 'omega');
    props.projects[0] = { ...projects[0]!, name: base + 'alpha' };
    await render(props);
    const [near, far] = sessionRows();
    expect(near?.getAttribute('aria-label')).toContain(base + 'alpha');
    expect(far?.getAttribute('aria-label')).toContain(base + 'omega');
    expect(near?.querySelector('.palette-session-id')?.textContent).toBe('#10000000');
    expect(far?.querySelector('.palette-session-id')?.textContent).toBe('#10000001');
  });

  it('keeps tags compact and unique even when both ends of the IDs repeat', async () => {
    const sessions = ['10000000', '20000000'].flatMap(prefix => ['0001', '0002'].map(suffix => ({
      ...twin, id: prefix + '-1111-4111-8111-11111111' + suffix,
    })));
    await render({ sessions });
    const tags = sessionRows().map(row => row.querySelector('.palette-session-id')?.textContent);
    expect(new Set(tags)).toEqual(new Set(['1000…0001', '1000…0002', '2000…0001', '2000…0002']));
  });
});

describe('New session inside a project filter', () => {
  const action = () => host.querySelector<HTMLElement>('.palette-draft-row');
  const filter = async (path: string) => {
    await chooseScope('sessions');
    await click('.palette-project-filter');
    await click('.palette-filter-row[data-path="' + path + '"]');
  };

  it('uses the same-project command only after deliberate keyboard selection, preserving search and scope', async () => {
    await render();
    await chooseScope('sessions');
    await type('project:C:/work');
    await key('Enter');
    expect(input().value).toBe('');
    expect(selectedScope()).toBe('Sessions');
    expect(action()?.getAttribute('aria-label')).toBe('New session in ' + here);
    expect(titles()).toEqual(['Local']);
    await act(async () => { action()?.dispatchEvent(new MouseEvent('mousemove', { bubbles: true })); });
    expect(active()).toBeNull();
    await key('Enter');
    await key('Enter', { repeat: true });
    expect(open).not.toHaveBeenCalled();
    expect(pick).not.toHaveBeenCalled();
    await key('ArrowDown');
    expect(active()).toBe(action());
    await key('ArrowDown');
    expect(active()?.textContent).toContain('Local');
    await key('ArrowUp');
    expect(active()).toBe(action());
    for (const init of [{ repeat: true }, { ctrlKey: true }, { altKey: true }, { isComposing: true }]) {
      await key('Enter', init);
    }
    expect(open).not.toHaveBeenCalled();
    await key('Enter');
    expect(open).toHaveBeenCalledExactlyOnceWith(here);
    expect(pick).not.toHaveBeenCalled();
    expect(files).not.toHaveBeenCalled();
    expect(invoke).not.toHaveBeenCalled();
  });

  it.each([true, false])('offers a verified other project by pointer, including an empty project (%s)', async empty => {
    const saved = empty ? { ...source, projects: [groups[0]!, { ...groups[1]!, session_count: 0 }] } : source;
    await render({ inventory: { ...inventory, source: saved } });
    await filter(other);
    expect(titles()).toEqual(empty ? [] : ['Visible', 'Muted']);
    expect(action()?.textContent).toContain('New session');
    expect(action()?.title).toContain(other);
    expect(active()).toBeNull();
    await act(async () => { action()?.dispatchEvent(new MouseEvent('click', { bubbles: true, ctrlKey: true })); });
    expect(open).not.toHaveBeenCalled();
    await click('.palette-draft-row');
    expect(open).toHaveBeenCalledExactlyOnceWith(other);
    expect(pick).not.toHaveBeenCalled();
    expect(invoke.mock.calls).toEqual(empty ? [] : [['get_home_overview', { workspace: other }]]);
    expect(files).not.toHaveBeenCalled();
  });

  it('keeps a typed query, Archive, All and a cleared filter outside draft creation', async () => {
    await render();
    await type('Loc');
    await filter(here);
    expect(input().value).toBe('Loc');
    expect(action()).toBeNull();
    expect(titles()).toEqual(['Local']);
    await type('');
    const previous = action()!;
    expect(previous).not.toBeNull();
    await chooseScope('archived');
    expect(action()).toBeNull();
    await chooseScope('quick');
    expect(action()).toBeNull();
    await chooseScope('sessions');
    expect(action()).not.toBeNull();
    await key('Backspace');
    expect(action()).toBeNull();
    act(() => previous.click());
    expect(open).not.toHaveBeenCalled();
    expect(pick).not.toHaveBeenCalled();
  });

  it('requires a new choice after a failed or interrupted history lookup', async () => {
    let reject!: (error: Error) => void;
    invoke.mockReturnValueOnce(new Promise((_, fail) => { reject = fail; }));
    await render();
    await filter(other);
    expect(action()).toBeNull();
    await key('Enter');
    await act(async () => reject(new Error('fixture')));
    expect(action()).toBeNull();
    await key('Enter');
    await click('.palette-empty-clear');
    expect(action()).not.toBeNull();
    expect(active()).toBeNull();
    await key('Enter');
    expect(open).not.toHaveBeenCalled();
    expect(pick).not.toHaveBeenCalled();
  });

  it('refuses stale owners, ambiguous aliases and blocked projects without redirecting Enter', async () => {
    for (const changes of [
      { projectBlocked: 'Finish the current turn' },
      { inventory: { ...inventory, loading: true } },
      { inventory: { ...inventory, source: { ...source } } },
      { inventory: { ...inventory, board: { ...inventory.board, activeSession: null } } },
      { inventory: { ...inventory, board: { ...inventory.board, activeSession: { ...local, created_at: NOW + 1 } } } },
      { projects: [projects[0]!, projects[1]!, projects[0]!] },
      { projects: [{ ...projects[0]!, name: 'Renamed' }, projects[1]!] },
      { projects: [{ ...projects[0]!, isCurrent: false }, projects[1]!] },
      { workspacePath: other },
      { onOpenProject: undefined },
    ]) {
      await render();
      await filter(here);
      await key('ArrowDown');
      const before = action();
      expect(before).not.toBeNull();
      expect(active()).toBe(before);
      await render(changes);
      expect(action()).toBeNull();
      act(() => before!.click());
      await key('Enter');
      expect(open).not.toHaveBeenCalled();
      expect(pick).not.toHaveBeenCalled();
    }
  });

  it('will not open a scrolled-away row or commit a previously selected result over new input', async () => {
    await render();
    await filter(here);
    await key('ArrowDown');
    const row = action()!;
    expect(active()).toBe(row);
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set?.call(input(), 'changed');
    await key('Enter');
    act(() => row.click());
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set?.call(input(), '');
    row.getBoundingClientRect = () => ({ top: -42, bottom: -4 } as DOMRect);
    await key('Enter');
    act(() => { host.querySelector('.palette-list')!.dispatchEvent(new Event('scroll')); });
    expect(active()).toBeNull();
    await key('Enter');
    expect(open).not.toHaveBeenCalled();
    expect(pick).not.toHaveBeenCalled();
  });
});

describe('Quick switcher tabs', () => {
  it.each([false, true])('moves the whole search and backward selection through public scopes (Mac %s)', async mac => {
    const restore = vi.fn();
    await render({ pickerKeymap: effectiveKeymap({}, mac), onPickArchived: restore });
    await type('Local שלום');
    input().setSelectionRange(1, 4, 'backward');
    const pair = 'Control+Tab Control+Shift+Tab';
    expect(input().getAttribute('aria-keyshortcuts')).toContain(pair);
    expect(host.querySelector('[role=tablist]')?.getAttribute('aria-keyshortcuts')).toBe(pair);
    expect(input().getAttribute('aria-description')).toContain('Ctrl+Tab and Ctrl+Shift+Tab');
    expect(host.querySelector('.palette-footer')?.textContent).toContain('Ctrl+Tab');
    for (const shiftKey of [false, true]) {
      for (const label of shiftKey ? ['Commands', 'Projects', 'Sessions', 'All'] : ['Sessions', 'Projects', 'Commands', 'All']) {
        await key('Tab', { ctrlKey: true, shiftKey });
        expect(selectedScope()).toBe(label);
        expect(document.activeElement).toBe(input());
        expect([input().value, input().selectionStart, input().selectionEnd, input().selectionDirection])
          .toEqual(['Local שלום', 1, 4, 'backward']);
        await key('Tab', { ctrlKey: true, shiftKey, repeat: true });
        expect(selectedScope()).toBe(label);
        expect(titles()).not.toContain('Archived');
      }
    }
    await key('Tab', { shiftKey: true });
    expect(document.activeElement).toBe(scopeTab('quick'));
    await key('End', {}, scopeTab('quick'));
    expect(document.activeElement).toBe(scopeTab('archived'));
    await key('Tab', { ctrlKey: true }, scopeTab('archived'));
    expect(selectedScope()).toBe('Sessions');
    expect(document.activeElement).toBe(input());
    expect([input().selectionStart, input().selectionEnd, input().selectionDirection]).toEqual([1, 4, 'backward']);
    await chooseScope('archived');
    expect(selectedScope()).toBe('Archived');
    await key('Tab', { ctrlKey: true, shiftKey: true });
    expect(selectedScope()).toBe('Commands');
    expect(restore).not.toHaveBeenCalled();
    expect(pick).not.toHaveBeenCalled();
    expect(open).not.toHaveBeenCalled();
  });

  it('retains normal Tab and does not borrow customized shortcuts or move through composition and project controls', async () => {
    await render({ pickerKeymap: effectiveKeymap({ nextTab: ['F8'] }, false) });
    await type('Local');
    input().setSelectionRange(1, 4, 'backward');
    expect(input().getAttribute('aria-keyshortcuts')).not.toContain('Control+Tab');
    expect(input().getAttribute('aria-description')).toContain('arrow keys and Enter');
    expect(host.querySelector('[role=tablist]')?.getAttribute('aria-keyshortcuts')).toBeNull();
    expect(host.querySelector('.palette-footer')?.textContent).not.toContain('Ctrl+Tab');
    await key('Tab', { ctrlKey: true });
    await key('Tab', { ctrlKey: true, shiftKey: true });
    expect(selectedScope()).toBe('All');
    await key('Tab');
    expect(document.activeElement).toBe(host.querySelector('.palette-project-filter'));
    await key('Tab', { shiftKey: true }, document.activeElement!);
    expect(document.activeElement).toBe(input());
    await render({ pickerKeymap: effectiveKeymap({}, false) });
    for (const init of [{ isComposing: true }, { keyCode: 229 }, { altKey: true }, { metaKey: true }, { repeat: true }]) {
      await key('Tab', { ctrlKey: true, ...init });
      expect(selectedScope()).toBe('All');
    }
    const overlay = host.appendChild(document.createElement('div'));
    overlay.setAttribute('aria-modal', 'true');
    await key('Tab', { ctrlKey: true });
    expect(selectedScope()).toBe('All');
    overlay.remove();
    act(() => scopeTab('projects').focus());
    await key('Tab', { ctrlKey: true });
    expect(document.activeElement).toBe(scopeTab('projects'));
    expect(selectedScope()).toBe('All');
    act(() => input().focus());
    await key('o', { ctrlKey: true });
    expect(host.querySelector('[role=dialog]')?.getAttribute('aria-label')).toBe('Filter by project');
    await key('Tab', { ctrlKey: true });
    expect(selectedScope()).toBe('All');
    expect(input().getAttribute('aria-keyshortcuts') ?? '').not.toContain('Control+Tab');
    await key('Escape');
    expect(input().value).toBe('Local');
    expect([input().selectionStart, input().selectionEnd, input().selectionDirection]).toEqual([1, 4, 'backward']);
    expect(close).not.toHaveBeenCalled();
  });

  it('turns bug project:river into a scoped query and keeps it through Archived without starting a new thread', async () => {
    const restore = vi.fn();
    const first = { ...local, title: 'bug in local project' };
    const second = { ...visible, title: 'bug in river' };
    const archived = { ...rows[3]!, title: 'bug fixed in river' };
    const overview = { ...source, sessions: [first, second, archived, muted, ...rows.slice(4)] };
    const scope = { ...inventory, source: overview };
    localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ archived: [archived.id] }));
    await render({
      inventory: scope, sessions: [first, second], archived: [archived], onPickArchived: restore,
      projects: [projects[0]!, { ...projects[1]!, name: 'River' }],
    });
    await type('bug project:river');
    await act(async () => { await vi.advanceTimersByTimeAsync(500); });
    expect(active()?.textContent).toContain('River');
    expect(titles()).toEqual([]);
    expect(files).not.toHaveBeenCalled();
    expect(invoke).not.toHaveBeenCalled();
    await key('Enter');
    expect(selectedScope()).toBe('All');
    expect(input().value).toBe('bug');
    expect(input().selectionStart).toBe(3);
    expect(titles()).toEqual([second.title]);
    await chooseScope('sessions');
    expect(input().value).toBe('bug');
    expect(titles()).toEqual([second.title]);
    await chooseScope('archived');
    expect(input().value).toBe('bug');
    expect(titles()).toEqual([archived.title]);
    expect(active()).toBeNull();
    await key('Enter');
    expect(restore).not.toHaveBeenCalled();
    await key('ArrowDown');
    await key('Enter');
    expect(restore).toHaveBeenCalledWith(archived, overview);
    expect(pick).not.toHaveBeenCalled();
    expect(open).not.toHaveBeenCalled();
    expect(files).not.toHaveBeenCalled();
    expect(invoke).not.toHaveBeenCalled();
  });

  it('uses the current quick switcher binding, preserves selection on cancel and clears only an empty filter', async () => {
    const pickerKeymap = effectiveKeymap({ openProject: ['Mod+Alt+P'] }, true);
    expect(pickerKeymap.byChord['Mod+Alt+P']).toBe('openProject');
    await render({ pickerKeymap });
    await chooseScope('sessions');
    await type('Local');
    input().setSelectionRange(1, 4, 'backward');
    const chord = { metaKey: true, altKey: true, code: 'KeyP' };
    await key('o', { metaKey: true });
    expect(host.querySelector('.palette-filter-row')).toBeNull();
    for (const init of [{ ...chord, repeat: true }, { ...chord, isComposing: true }]) {
      await key('p', init);
      expect(host.querySelector('.palette-filter-row')).toBeNull();
    }
    await key('p', chord);
    expect(input().value).toBe('');
    expect(host.querySelectorAll('.palette-filter-row')).toHaveLength(3);
    await type('D:/work');
    await key('Escape');
    expect(close).not.toHaveBeenCalled();
    expect([input().value, input().selectionStart, input().selectionEnd, input().selectionDirection])
      .toEqual(['Local', 1, 4, 'backward']);
    await click('.palette-project-filter');
    await click('.palette-filter-row[data-path="' + other + '"]');
    expect(input().value).toBe('Local');
    expect(titles()).toEqual([]);
    await type('Visible');
    expect(titles()).toEqual(['Visible']);
    await type('');
    await key('Backspace', { repeat: true });
    expect(titles()).toEqual(['Visible', 'Muted']);
    await key('Backspace');
    expect(titles()).toEqual(['Local']);
    expect(selectedScope()).toBe('Sessions');
    expect(document.activeElement).toBe(input());
    expect(invoke.mock.calls).toEqual([['get_home_overview', { workspace: other }]]);
  });

  it('does not show a stale project, reuse a changed alias or transfer a scoped pick to another owner', async () => {
    const named = [projects[0]!, { ...projects[1]!, name: 'Rivière' }];
    const settings = { projects: named };
    await render(settings);
    await type('Visible project:riv');
    await key('Enter');
    expect(titles()).toEqual(['Visible']);
    await render({ ...settings, inventory: { ...inventory, loading: true } });
    expect(titles()).toEqual([]);
    await key('Enter');
    await render({ projects: named.map((p, i) => ({ ...p, name: i ? 'Other' : 'Rivière' })) });
    expect(titles()).toEqual([]);
    expect(host.textContent).toContain('no longer available');
    await key('Enter');
    await render({ ...settings, inventory: { ...inventory, hidden: [...inventory.hidden, visible.id] } });
    expect(titles()).toEqual([]);
    await key('Enter');
    expect(pick).not.toHaveBeenCalled();
    expect(open).not.toHaveBeenCalled();
    expect(files).not.toHaveBeenCalled();
  });

  it('uses only unbound Mac aliases while the palette input owns focus', async () => {
    await render({ pickerKeymap: effectiveKeymap({}, true) });
    const before = active();
    expect(before).not.toBeNull();
    await key('n', { ctrlKey: true });
    expect(active()).not.toBe(before);
    await key('π', { code: 'KeyP', ctrlKey: true });
    expect(active()).toBe(before);
    await render({ pickerKeymap: effectiveKeymap({ quickOpen: ['Ctrl+N'] }, true) });
    expect(input().getAttribute('aria-keyshortcuts')).toContain('Control+P');
    expect(input().getAttribute('aria-keyshortcuts')).not.toContain('Control+N');
    await key('n', { ctrlKey: true });
    await key('p', { ctrlKey: true, code: 'KeyN' });
    expect(active()).toBe(before);
    act(() => scopeTab('quick').focus());
    await key('p', { ctrlKey: true });
    expect(active()).toBe(before);
    expect(pick).not.toHaveBeenCalled();
    expect(open).not.toHaveBeenCalled();
    expect(close).not.toHaveBeenCalled();
  });

  it('preserves query, selection and focus across pointer and keyboard changes and ignores IME and modified edges', async () => {
    await render({ commands: [{ id: 'home', label: 'Home', description: 'Local projects', keywords: [] }] });
    expect(selectedScope()).toBe('All');
    expect(scopeTab('quick').getAttribute('aria-controls')).toBe(host.querySelector('[role=tabpanel]')?.id);
    await type('Local');
    input().setSelectionRange(1, 4, 'backward');
    await key('ArrowRight');
    expect(selectedScope()).toBe('All');
    await chooseScope('sessions');
    expect(selectedScope()).toBe('Sessions');
    expect(titles()).toEqual(['Local']);
    expect(input().value).toBe('Local');
    expect([input().selectionStart, input().selectionEnd, input().selectionDirection]).toEqual([1, 4, 'backward']);
    expect(document.activeElement).toBe(input());
    input().setSelectionRange(5, 5);
    for (const init of [{ isComposing: true }, { keyCode: 229 }, { repeat: true }, { ctrlKey: true },
      { altKey: true }, { shiftKey: true }, { metaKey: true }]) {
      await key('ArrowRight', init);
      expect(selectedScope()).toBe('Sessions');
    }
    await key('ArrowRight');
    expect(selectedScope()).toBe('Projects');
    expect(titles()).toEqual([]);
    await key('ArrowRight');
    expect(selectedScope()).toBe('Commands');
    expect(active()?.textContent).toContain('Home');
    await key('ArrowRight');
    expect(selectedScope()).toBe('All');
    await type('>Local');
    expect(selectedScope()).toBe('Commands');
    await act(async () => { await vi.advanceTimersByTimeAsync(500); });
    expect(files).not.toHaveBeenCalled();
    expect(invoke).not.toHaveBeenCalled();
    await key('Escape');
    expect(close).toHaveBeenCalledTimes(1);
  });

  it('keeps keyboard traversal independent of activation and requires a separate deliberate restore', async () => {
    const restore = vi.fn();
    const old = rows[3]!;
    localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ archived: [old.id] }));
    const settings = { inventory: { ...inventory, source: { ...source, sessions: rows } }, onPickArchived: restore, archived: [old] };
    await render(settings);
    await type('chat');
    await key('Tab', { shiftKey: true });
    expect(document.activeElement).toBe(scopeTab('quick'));
    await key('End', {}, scopeTab('quick'));
    expect(document.activeElement).toBe(scopeTab('archived'));
    expect(selectedScope()).toBe('All');
    expect(titles()).not.toContain(old.title);
    await key('Tab', { shiftKey: true }, scopeTab('archived'));
    expect(document.activeElement).toBe(host.querySelector('.palette-clear'));
    await key('Tab', {}, document.activeElement!);
    expect(document.activeElement).toBe(scopeTab('quick'));
    await key('ArrowLeft', {}, scopeTab('quick'));
    expect(document.activeElement).toBe(scopeTab('archived'));
    await key('Enter', { ctrlKey: true }, scopeTab('archived'));
    expect(selectedScope()).toBe('All');
    await key('Enter', {}, scopeTab('archived'));
    expect(selectedScope()).toBe('Archived');
    expect(document.activeElement).toBe(input());
    expect(input().value).toBe('chat');
    await type('Archived');
    expect(titles()).toEqual(['Archived']);
    expect(active()).toBeNull();
    await key('Enter');
    await key('ArrowDown');
    for (const init of [{ repeat: true }, { altKey: true }, { metaKey: true }, { ctrlKey: true }, { shiftKey: true }]) {
      await key('Enter', init);
    }
    expect(restore).not.toHaveBeenCalled();
    await key('Enter');
    expect(restore).toHaveBeenCalledWith(old, settings.inventory.source);
    await render({ ...settings, archived: [{ ...old, created_at: old.created_at + 1 }] });
    expect(active()).toBeNull();
    await key('Enter');
    expect(restore).toHaveBeenCalledTimes(1);
    expect(pick).not.toHaveBeenCalled();
    expect(open).not.toHaveBeenCalled();
    expect(invoke).not.toHaveBeenCalled();
  });

  it('filters hidden, pending, child, ambiguous and stale chats and drops external visibility changes', async () => {
    const archived = rows.slice(1);
    const all = archived.map((row) => row.id);
    const hidden = rows[4]!;
    const child = { ...muted, parent_id: local.id };
    const duplicate = { ...visible };
    localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ archived: all }));
    const settings = { archived, onPickArchived: vi.fn(), inventory: {
      ...inventory, archived: all, source: { ...source, sessions: [...rows.slice(0, 2), duplicate, child, ...rows.slice(3)] },
    } };
    await render(settings);
    await chooseScope('archived');
    expect(titles()).toEqual(['Archived']);
    await key('ArrowDown');
    localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ archived: all, hidden: [hidden.id, rows[3]!.id] }));
    act(() => { window.dispatchEvent(new StorageEvent('storage', { key: SESSION_STATE_STORAGE_KEY })); });
    expect(titles()).toEqual([]);
    await key('Enter');
    expect(settings.onPickArchived).not.toHaveBeenCalled();
    await render({ ...settings, projectBlocked: 'Workspace in use' });
    expect(host.textContent).toContain('Workspace in use');
    expect(titles()).toEqual([]);
    await render({ ...settings, archiveBlocked: 'Finish or undo the pending deletion first.' });
    expect(host.textContent).toContain('Finish or undo the pending deletion first.');
    expect(titles()).toEqual([]);
    await render({ mode: 'archived' });
    expect(host.querySelector('.quick-switch-tabs')).toBeNull();
  });

  it('appends actions to typed All queries without assigning Enter before or after a slow file result', async () => {
    const onCommand = vi.fn();
    const onOpenFile = vi.fn();
    const action = { id: 'delete-session' as const, label: 'Delete chat', description: 'Remove', keywords: [] };
    let resolve!: (rows: { name: string; path: string; dir: string }[]) => void;
    await render({ onCommand, onOpenFile, commands: [action], searchFiles: () => new Promise((done) => { resolve = done; }) });
    expect(host.querySelector('.palette-command-row')).toBeNull();
    await type('Delete');
    await act(async () => { await vi.advanceTimersByTimeAsync(400); });
    expect(host.querySelector('.palette-command-row')?.textContent).toContain('Delete chat');
    expect(active()).toBeNull();
    await key('Enter');
    await act(async () => resolve([{ name: 'Delete.rs', path: 'Delete.rs', dir: '' }]));
    expect(active()?.textContent).toContain('Delete.rs');
    await key('Enter');
    expect(onOpenFile).toHaveBeenCalledWith('Delete.rs');
    await type('Remove');
    await act(async () => { await vi.advanceTimersByTimeAsync(400); });
    await act(async () => resolve([]));
    act(() => { host.querySelector('.palette-command-row')!.dispatchEvent(new MouseEvent('mousemove', { bubbles: true })); });
    expect(active()).toBeNull();
    await key('Enter');
    await key('ArrowDown');
    await key('Enter', { ctrlKey: true });
    expect(onCommand).not.toHaveBeenCalled();
    await key('Enter');
    expect(onCommand).toHaveBeenCalledExactlyOnceWith('delete-session');
    await type('Delet');
    await act(async () => { await vi.advanceTimersByTimeAsync(400); });
    await key('ArrowDown');
    expect(active()?.textContent).toContain('Delete chat');
    await act(async () => resolve([{ name: 'Delete.rs', path: 'Delete.rs', dir: '' }]));
    expect(active()?.textContent).toContain('Delete chat');
    expect(onCommand).toHaveBeenCalledTimes(1);
  });

  it('keeps late file results out of Sessions and project browsing returns to its original tab', async () => {
    let complete!: (rows: { path: string; name: string; dir: string }[]) => void;
    await render({ searchFiles: () => new Promise((resolve) => { complete = resolve; }) });
    await type('app');
    await act(async () => { await vi.advanceTimersByTimeAsync(400); });
    await chooseScope('sessions');
    await act(async () => complete([{ path: 'app.rs', name: 'app.rs', dir: '' }]));
    expect(host.querySelector('.palette-file-row')).toBeNull();
    expect(titles()).toEqual(['Local']);
    await key('Enter');
    expect(pick).toHaveBeenCalledWith(local, source);
    await chooseScope('projects');
    await drill();
    expect(host.querySelector('.quick-switch-tabs')).toBeNull();
    expect(titles()).toEqual(['Visible', 'Muted']);
    await key('Escape');
    expect(selectedScope()).toBe('Projects');
    expect(input().value).toBe('app');
    expect(active()?.dataset.path).toBe(other);
  });
});

describe('Quick switcher archive recovery in the desktop app', () => {
  const target = rows[3]!;
  const archive = (ids = [target.id], hidden: string[] = []) => localStorage.setItem(
    SESSION_STATE_STORAGE_KEY, JSON.stringify({ archived: ids, hidden, pinned: [local.id], muted: [muted.id] }),
  );
  const stored = () => JSON.parse(localStorage.getItem(SESSION_STATE_STORAGE_KEY)!);
  const button = () => host.querySelector<HTMLButtonElement>('.palette-unarchive')!;
  const calls = (name: string) => invoke.mock.calls.filter(([command]) => command === name);
  const replay = 'replay_session_archives';

  it('requires a unique known archived owner, including local chats beyond the recent page', () => {
    const board = { ...inventory.board, activeSession: null };
    const scope = { ...inventory, board, archived: [target.id, local.id] };
    expect(quickArchiveOwner(local, { ...scope, source: { ...source, sessions: [] } })).toBe(true);
    expect(quickArchiveOwner(target, scope)).toBe(false);
    const overview = { ...source, sessions: [target] };
    expect(quickArchiveOwner(target, { ...scope, source: overview })).toBe(true);
    const alias = { ...target, id: ' ' + target.id + ' ' };
    for (const candidate of [
      { ...overview, sessions: [target, alias] },
      { ...overview, sessions: [target, target] },
      { ...overview, sessions: [{ ...target, title: 'Updated' }] },
      { ...overview, sessions: [{ ...target, updated_at: target.updated_at + 1 }] },
      { ...overview, sessions: [{ ...target, workspace_path: here }] },
      { ...overview, sessions: [{ ...target, created_at: target.created_at + 1 }] },
      { ...overview, running_session_ids: [target.id] },
      { ...overview, running_session_ids: [alias.id] },
      { ...overview, running_session_ids: ['unknown'] },
    ]) expect(quickArchiveOwner(target, { ...scope, source: candidate })).toBe(false);
    for (const patch of [{ hidden: [target.id] }, { pending: [target.id] }, { loading: true }, { archived: [] },
      { error: true }, { board: { ...board, sessions: [alias] } }]) {
      expect(quickArchiveOwner(target, { ...scope, source: overview, ...patch })).toBe(false);
    }
  });

  it.each(['reordered', 'replaced', 'new inventory', 'renamed', 'busy', 'hidden', 'stale button', 'stale row'])(
    'does not unarchive a changed or obscured selection or open its replacement (%s)', async reason => {
      const ids = [visible.id, target.id];
      archive(ids);
      const onUnarchive = vi.fn(async () => true);
      const onPickArchived = vi.fn();
      const overview = { ...source, sessions: [local, visible, target] };
      const props = { archived: [visible, target], inventory: { ...inventory, archived: ids, source: overview },
        onPickArchived, onUnarchive };
      await render(props);
      await chooseScope('archived');
      expect(titles()).toEqual([visible.title, target.title]);
      await key('ArrowDown');
      await key('ArrowDown');
      expect(active()!.textContent).toContain(target.title);
      expect(button().disabled).toBe(false);
      expect(input().getAttribute('aria-keyshortcuts')).toContain('Shift+Enter');
      if (reason.startsWith('stale')) {
        const footer = reason === 'stale button';
        const event = (type: string) => new MouseEvent(type, { bubbles: true, detail: 1, shiftKey: !footer });
        await act(async () => { (footer ? button() : active()!).dispatchEvent(event('pointerdown')); });
        await key('ArrowUp');
        expect(active()!.textContent).toContain(visible.title);
        await act(async () => { (footer ? button() : active()!).dispatchEvent(event('click')); });
      } else {
        if (reason === 'hidden') {
          active()!.getBoundingClientRect = () => new DOMRect(0, 100, 100, 40);
        } else {
          if (reason === 'new inventory') await render({ ...props, inventory: { ...props.inventory, source: { ...overview } } });
          if (reason === 'busy') await render({ ...props, archiveBlocked: 'Wait' });
          if (reason === 'reordered') await render({ ...props, archived: [target] });
          if (reason === 'replaced') await render({ ...props, archived: [visible, { ...target }] });
          if (reason === 'renamed') await render({ ...props, archived: [visible, { ...target, title: 'Other' }] });
          expect(button().disabled).toBe(true);
        }
        await key('Enter', { shiftKey: true });
        await click('.palette-unarchive');
      }
      expect(onUnarchive).not.toHaveBeenCalled();
      expect(onPickArchived).not.toHaveBeenCalled();
      expect(stored().archived).toEqual(ids);
      expect(close).not.toHaveBeenCalled();
    });

  async function mountArchived(reply: () => Promise<unknown>, stillArchived = () => true) {
    archive();
    invoke.mockImplementation(async (name: string) => {
      switch (name) {
        case 'bootstrap': return snapshot({ workspace_path: here, session: local, sessions: [local],
          messages: [userMessage(MESSAGE_ID, 'Original', NOW, local.id)] });
        case 'get_home_overview': return { ...source, sessions: [local, target] };
        case 'list_projects': return groups;
        case 'get_session_archives': return { [target.id]: stillArchived() };
        case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
        case 'pending_questions': case 'pending_secret_requests': case 'list_empty_sessions': return [];
        case replay: return reply();
        default: throw new Error('Unexpected IPC ' + name);
      }
    });
    await act(async () => root.render(createElement(App)));
    const composer = host.querySelector<HTMLTextAreaElement>('.composer-input')!;
    act(() => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(composer, 'Draft 雪');
      composer.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await key('o', { ctrlKey: true }, window);
    await chooseScope('archived');
    await type('Archiv');
    expect(titles()).toEqual([target.title]);
    expect(button().disabled).toBe(true);
    await key('Enter', { shiftKey: true });
    expect(calls(replay)).toEqual([]);
    await key('ArrowDown');
    expect(button().disabled).toBe(false);
    return composer;
  }

  it.each(['keyboard', 'button', 'shift click', 'denied', 'rejected', 'partial', 'hidden', 'concurrent', 'storage'])(
    'keeps the query and current draft while restoring only a checked archived row in place (%s)', async outcome => {
      const composer = await mountArchived(async () => {
        if (outcome === 'denied') return false;
        if (outcome === 'rejected') throw new Error('private host failure');
        if (outcome === 'partial') return { ok: true };
        return true;
      });
      const invalid = outcome === 'hidden' || outcome === 'concurrent';
      if (outcome === 'hidden') archive([target.id], [target.id]);
      if (outcome === 'concurrent') archive([target.id, visible.id]);
      const original = Storage.prototype.setItem;
      const save = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(function (this: Storage, key, value) {
        if (key === SESSION_STATE_STORAGE_KEY && outcome === 'storage') throw new Error('private host failure');
        return original.call(this, key, value);
      });
      try {
        for (const init of [{ repeat: true }, { isComposing: true }, { ctrlKey: true }, { metaKey: true }, { altKey: true }]) {
          await key('Enter', { shiftKey: true, ...init });
        }
        expect(calls(replay)).toEqual([]);
        if (outcome === 'button') {
          act(() => button().focus());
          await click('.palette-unarchive');
        } else if (outcome === 'shift click') {
          for (const name of ['pointerdown', 'click']) await act(async () => {
            active()!.dispatchEvent(new MouseEvent(name, { bubbles: true, cancelable: true, shiftKey: true, detail: 1 }));
          });
        } else await key('Enter', { shiftKey: true });
      } finally { save.mockRestore(); }
      expect(calls(replay)).toEqual(invalid ? [] : [[replay, {
        expectedWorkspace: here, owners: [[target.id, other, target.created_at]], archived: false,
      }]]);
      const success = ['keyboard', 'button', 'shift click', 'storage'].includes(outcome);
      expect(titles()).toEqual(success ? [] : [target.title]);
      if (outcome === 'storage') expect(host.textContent).toContain('Reopen the app to refresh the saved list.');
      if (!success) expect(host.textContent).toContain('Could not verify the change');
      expect(host.textContent).not.toContain('private host failure');
      expect(stored()).toMatchObject({
        archived: success && outcome !== 'storage' ? [] : outcome === 'concurrent' ? [target.id, visible.id] : [target.id],
        hidden: outcome === 'hidden' ? [target.id] : [], muted: [muted.id], pinned: [local.id],
      });
      expect(document.activeElement).toBe(input());
      expect(input().value).toBe('Archiv');
      expect(selectedScope()).toBe('Archived');
      await key('Escape');
      expect(composer.isConnected).toBe(true);
      expect(composer.value).toBe('Draft 雪');
      expect(calls('open_session_anywhere')).toEqual([]);
      expect(calls('set_session_archived')).toEqual([]);
      expect(calls('search_workspace_files')).toEqual([]);
    });

  it.each(['dismiss', 'new query', 'other archives'])(
    'keeps newer UI intact if the host finishes after %s', async reason => {
      let resolve!: (success: boolean) => void;
      let saved = true;
      const composer = await mountArchived(() => new Promise<boolean>(done => { resolve = done; }), () => saved);
      await key('Enter', { shiftKey: true });
      expect(calls(replay)).toHaveLength(1);
      if (reason === 'dismiss') await key('Escape');
      if (reason === 'new query') await type('Updated text');
      if (reason === 'other archives') archive([target.id, visible.id]);
      saved = false;
      await act(async () => resolve(true));
      expect(stored().archived).toEqual(reason === 'other archives' ? [visible.id] : []);
      if (reason === 'dismiss') expect(input()).toBeNull();
      else {
        expect(input().value).toBe(reason === 'new query' ? 'Updated text' : 'Archiv');
        expect(document.activeElement).toBe(input());
        expect(selectedScope()).toBe('Archived');
        expect(active()).toBeNull();
      }
      expect(composer.value).toBe('Draft 雪');
      expect(calls('open_session_anywhere')).toEqual([]);
      expect(calls(replay)).toHaveLength(1);
      expect(calls('set_session_archived')).toEqual([]);
    });

  it('serializes duplicate unarchive keys and clicks, tolerates a refusal and requires explicit retry', async () => {
    let resolve!: (success: boolean) => void;
    const reply = vi.fn().mockImplementationOnce(() => new Promise<boolean>(done => { resolve = done; }))
      .mockResolvedValueOnce(true);
    await mountArchived(reply);
    await key('Enter', { shiftKey: true });
    expect(button().disabled).toBe(true);
    await key('Enter', { shiftKey: true });
    await key('Enter');
    await click('.palette-session-row');
    expect(calls(replay)).toHaveLength(1);
    expect(calls('open_session_anywhere')).toHaveLength(0);
    await act(async () => resolve(false));
    expect(stored().archived).toEqual([target.id]);
    expect(button().disabled).toBe(false);
    await key('Enter', { shiftKey: true });
    expect(calls(replay)).toHaveLength(2);
    expect(stored().archived).toEqual([]);
    expect(active()).toBeNull();
    await key('Enter', { shiftKey: true });
    expect(calls(replay)).toHaveLength(2);
    expect(calls('open_session_anywhere')).toEqual([]);
  });

  it.each(['restore', 'reject', 'moved', 'hidden', 'concurrent', 'storage'])(
    'checks the owner and persisted visibility and restores only after a successful open (%s)',
    async (outcome) => {
      const target = rows[3]!;
      const stored = (archived: string[], hidden: string[] = []) => {
        localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ archived, hidden, pinned: [local.id] }));
      };
      stored([target.id]);
      invoke.mockImplementation(async (name: string) => {
        switch (name) {
          case 'bootstrap': return snapshot({ workspace_path: here, session: local, sessions: [local],
            messages: [userMessage(MESSAGE_ID, 'Original', NOW, local.id)] });
          case 'get_home_overview': return { ...source, sessions: [local, target] };
          case 'list_projects': return groups;
          case 'open_session_anywhere': {
            if (outcome === 'reject') throw new Error('Chat disappeared');
            if (outcome === 'concurrent') stored([target.id, visible.id]);
            return snapshot({ workspace_path: outcome === 'moved' ? 'E:/work/app' : other, session: target,
              sessions: [target], messages: [userMessage(MESSAGE_ID, 'Recovered', NOW, target.id)] });
          }
          case 'get_session_archives': return {};
          case 'replay_session_archives': return true;
          case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
          case 'pending_questions': case 'pending_secret_requests': case 'list_empty_sessions': return [];
          default: throw new Error('Unexpected IPC ' + name);
        }
      });
      await act(async () => root.render(createElement(App)));
      await key('o', { ctrlKey: true }, window);
      expect(selectedScope()).toBe('All');
      expect(titles()).not.toContain(target.title);
      await chooseScope('archived');
      expect(titles()).toEqual([target.title]);
      const calls = (command: string) => invoke.mock.calls.filter(([name]) => name === command);
      await key('Enter');
      expect(calls('open_session_anywhere')).toEqual([]);
      expect(calls('set_session_archived')).toEqual([]);
      await key('ArrowDown');
      if (outcome === 'hidden') stored([target.id], [target.id]);
      const original = Storage.prototype.setItem;
      const save = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(function (this: Storage, key, value) {
        if (key === SESSION_STATE_STORAGE_KEY && outcome === 'storage') throw new Error('Storage unavailable');
        return original.call(this, key, value);
      });
      try {
        await key('Enter');
      } finally {
        save.mockRestore();
      }
      expect(calls('open_session_anywhere')).toEqual(outcome === 'hidden' ? [] : [['open_session_anywhere', {
        sessionId: target.id, expectedWorkspace: other, expectedCreatedAt: target.created_at, expectedArchived: 'legacy',
      }]]);
      expect(calls('set_session_archived')).toEqual([]);
      expect(calls('replay_session_archives')).toEqual(outcome === 'restore' ? [['replay_session_archives', {
        expectedWorkspace: other, owners: [[target.id, other, target.created_at]], archived: false, expectedArchived: 'legacy',
      }]] : []);
      const persisted = JSON.parse(localStorage.getItem(SESSION_STATE_STORAGE_KEY)!);
      expect(persisted.pinned).toEqual([local.id]);
      expect(persisted.archived).toEqual(outcome === 'restore' ? []
        : outcome === 'concurrent' ? [target.id, visible.id] : [target.id]);
      if (outcome === 'storage') expect(host.textContent).toContain('Could not save the restored session.');
    },
  );
});

function localProjectHistory() {
  const sessions = Array.from({ length: 202 }, (_, i) => ({
    ...local, id: 'd0000000-1111-4111-8111-' + String(i + 1).padStart(12, '0'),
    title: 'Local project chat ' + (i + 1), updated_at: NOW - i,
  }));
  const source = { workspace_path: here, projects: [{ ...groups[0]!, session_count: sessions.length }],
    sessions: sessions.slice(0, 200) };
  const board = { workspacePath: here, sessions, activeSession: sessions[0]! };
  return { mode: 'projects' as const, projects: [{ ...projects[0]!, sessionCount: sessions.length }],
    inventory: { ...inventory, source, board } };
}

describe('local project matches past the recent page', () => {
  it('filters by title and exact ID before capping matches, without loading another page', async () => {
    const options = localProjectHistory();
    const { board, source } = options.inventory;
    await render(options);
    await key('Enter', { altKey: true });
    expect(titles()).toEqual(source.sessions.map(row => row.title));
    expect(host.textContent).toContain('Most recent 200 chats');
    for (const row of board.sessions.slice(199)) {
      await type(row.title);
      expect(titles()).toEqual([row.title]);
      expect(host.textContent).toContain('Matching chats');
      await type(row.id);
      expect(titles()).toEqual([row.title]);
      expect(active()?.textContent).toContain('ID match');
      await key('Enter');
      expect(pick).toHaveBeenLastCalledWith(row, source);
    }
    await type('project chat');
    expect(titles()).toEqual(source.sessions.map(row => row.title));
    expect(host.textContent).toContain('First 200 matches');
    await type('  ');
    expect(titles()).toHaveLength(200);
    expect(host.textContent).toContain('Most recent 200 chats');
    await act(async () => { await vi.advanceTimersByTimeAsync(400); });
    expect(invoke).not.toHaveBeenCalled();
    expect(files).not.toHaveBeenCalled();
    expect(open).not.toHaveBeenCalled();
  });

  it('requires a current, unique primary and clears a stale pick when the owner changes', async () => {
    const options = localProjectHistory();
    const { board, source } = options.inventory;
    const row = board.sessions[200]!;
    await render(options);
    await key('Enter', { altKey: true });
    await type('@session:' + row.id);
    expect(titles()).toEqual([row.title]);
    const replace = (next: typeof row) => ({ ...board, sessions: [...source.sessions, next] });
    await render({ ...options, inventory: { ...options.inventory, board: replace({ ...row, created_at: row.created_at + 1 }) } });
    expect(active()).toBeNull();
    await key('Enter');
    for (const changed of [
      { board: { ...board, sessions: source.sessions } },
      { board: replace({ ...row, created_at: 0 }) },
      { board: replace({ ...row, workspace_path: other }) },
      { board: { ...board, sessions: [...source.sessions, { ...row, parent_id: local.id }] } },
      { board: { ...board, activeSession: { ...row, created_at: row.created_at + 1 } } },
      { board: { ...board, sessions: [...board.sessions, row] } },
      { board: { ...board, sessions: [...board.sessions, { ...row, id: row.id.toUpperCase() }] } },
      { hidden: [row.id] }, { archived: [row.id] }, { pending: [row.id] },
      { source: { ...source, workspace_path: other } }, { loading: true }, { error: true },
    ]) {
      await render({ ...options, inventory: { ...options.inventory, ...changed } });
      expect(titles()).toEqual([]);
      await key('Enter');
    }
    await render(options);
    await type(row.title);
    expect(titles()).toEqual([row.title]);
    localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ hidden: [row.id] }));
    await act(async () => { window.dispatchEvent(new StorageEvent('storage', { key: SESSION_STATE_STORAGE_KEY })); });
    expect(titles()).toEqual([]);
    await key('Enter');
    expect(pick).not.toHaveBeenCalled();
    expect(files).not.toHaveBeenCalled();
    expect(invoke).not.toHaveBeenCalled();
  });
});

function foreignProjectHistory(count = 202) {
  const sessions = localProjectHistory().inventory.board.sessions.slice(0, count)
    .map(row => ({ ...row, workspace_path: other, title: row.title.replace('Local', 'Older') }));
  const project = { ...groups[1]!, session_count: sessions.length };
  const source = { workspace_path: here, projects: [groups[0]!, project], sessions: [local, ...sessions.slice(0, 199)] };
  const page = { workspace_path: here, projects: [project], sessions: sessions.slice(0, 200) };
  const options = { projects: [projects[0]!, { ...projects[1]!, sessionCount: sessions.length }],
    workspacePath: here, inventory: { ...inventory, source }, onBrowseSessions: vi.fn() };
  return { sessions, source, page, options };
}

describe('browsing a capped project in Search', () => {
  const button = () => host.querySelector<HTMLButtonElement>('[data-browse-sessions]');

  it('preserves the input until deliberate activation and sends only the chosen path and inventory', async () => {
    const { sessions, source, page, options } = foreignProjectHistory();
    invoke.mockResolvedValue(page);
    await render(options);
    await drill();
    expect(button()?.textContent).toBe('Browse all sessions');
    expect(titles()).toHaveLength(200);
    await type(sessions[201]!.id);
    expect(host.textContent).toContain('No matches in recent chats');
    expect(button()?.getAttribute('aria-description')).toContain(other);
    await key('Enter');
    expect(input().value).toBe(sessions[201]!.id);
    for (let i = 0; i < 6 && document.activeElement !== button(); i++) {
      await key('Tab', {}, document.activeElement!);
    }
    expect(document.activeElement).toBe(button());
    for (const init of [{ repeat: true }, { isComposing: true }, { keyCode: 229 }, { altKey: true },
      { metaKey: true }, { ctrlKey: true }, { shiftKey: true }]) {
      const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'Enter', ...init });
      await act(async () => { button()!.dispatchEvent(event); });
      expect(event.defaultPrevented).toBe(true);
    }
    expect(options.onBrowseSessions).not.toHaveBeenCalled();
    await key('Escape', {}, button()!);
    expect(button()).toBeNull();
    expect(document.activeElement).toBe(input());
    await key('Enter', { altKey: true });
    await type(sessions[201]!.title);
    await click('[data-browse-sessions]');
    expect(options.onBrowseSessions).toHaveBeenCalledExactlyOnceWith(other, source);
    expect(invoke.mock.calls).toEqual(Array(2).fill(['get_home_overview', { workspace: other }]));
    expect(pick).not.toHaveBeenCalled();
    expect(files).not.toHaveBeenCalled();
    expect(open).not.toHaveBeenCalled();
  });

  it('refuses orphan, canceled and outdated gestures, stale source, alias or owner and blocked projects', async () => {
    const { source, page, options } = foreignProjectHistory();
    invoke.mockResolvedValue(page);
    await render(options);
    await chooseScope('sessions');
    await click('.palette-project-filter');
    await click('.palette-filter-row[data-path="' + other + '"]');
    await type('A missing title');
    const gesture = (type: string) => act(async () => {
      button()!.dispatchEvent(new MouseEvent(type, { bubbles: true, detail: 1 }));
    });
    await gesture('click');
    await gesture('pointerdown');
    await gesture('pointercancel');
    await gesture('click');
    await gesture('pointerdown');
    await type('A different title');
    await gesture('click');
    const saved = button()!;
    await gesture('pointerdown');
    for (const changed of [
      { inventory: { ...options.inventory, source: { ...source } } },
      { inventory: { ...options.inventory, source: { ...source, projects: [groups[0]!] } } },
      { projects: options.projects.map(p => ({ ...p, name: 'Changed' })) },
      { projects: [...options.projects, options.projects[1]!] },
      { archiveBlocked: 'Pending deletion' }, { projectBlocked: 'Busy' },
      { inventory: { ...options.inventory, board: { ...inventory.board, activeSession: null } } },
    ]) {
      await render({ ...options, ...changed });
      expect(button()).toBeNull();
      await act(async () => { saved.click(); });
    }
    await render(options);
    expect(button()).toBeNull();
    expect(options.onBrowseSessions).not.toHaveBeenCalled();
    expect(pick).not.toHaveBeenCalled();
    expect(open).not.toHaveBeenCalled();
  });

  it('does not offer the route for complete or local metadata', async () => {
    const { page, options } = foreignProjectHistory(200);
    invoke.mockResolvedValue(page);
    await render(options);
    await drill();
    expect(titles()).toHaveLength(200);
    expect(button()).toBeNull();
    await key('Escape');
    await key('ArrowUp');
    await key('Enter', { altKey: true });
    expect(titles()).toEqual([local.title]);
    expect(button()).toBeNull();
    expect(options.onBrowseSessions).not.toHaveBeenCalled();
  });

  it('opens the scoped empty Search view, never a session, workspace, or pasted title search', async () => {
    const { sessions, source, page } = foreignProjectHistory();
    invoke.mockImplementation(async (name: string, args?: { workspace?: string }) => {
      switch (name) {
        case 'bootstrap': return snapshot({ workspace_path: here, session: local, sessions: [local] });
        case 'get_home_overview': return args?.workspace ? page : source;
        case 'list_projects': return source.projects;
        case 'get_session_archives': return {};
        case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
        case 'pending_questions': case 'pending_secret_requests': case 'list_empty_sessions': return [];
        default: throw new Error('Unexpected IPC ' + name);
      }
    });
    await act(async () => root.render(createElement(App)));
    await key('o', { ctrlKey: true }, window);
    await drill();
    await type(sessions[201]!.title);
    await click('[data-browse-sessions]');
    await act(async () => { await vi.advanceTimersByTimeAsync(500); });
    expect(input()).toBeNull();
    expect(host.querySelector<HTMLInputElement>('.search-field-input')?.value).toBe('');
    expect(host.querySelector<HTMLSelectElement>('.search-project-select')?.value).toBe(other);
    expect(invoke.mock.calls.filter(([name, args]) => name === 'open_session_anywhere' ||
      (name === 'get_home_overview' && args?.anchor))).toEqual([]);
  });
});

describe('partial archive coverage in the session pickers', () => {
  const page = { offset: 0, stamp: 'a'.repeat(16), older: { offset: 200, stamp: 'b'.repeat(16) } };
  const button = () => host.querySelector<HTMLButtonElement>('[data-browse-sessions]');
  const make = () => {
    const { source, sessions, options } = foreignProjectHistory();
    const overview = { ...source, page };
    return { overview, sessions, props: { ...options, inventory: { ...options.inventory, source: overview, archived: [] },
      archived: [], onUnarchive: vi.fn(async () => true), onPickArchived: vi.fn() } };
  };

  it('uses only proven gaps in foreign coverage, independent of visibility or typed text', () => {
    const { props, overview } = make();
    const scope = props.inventory;
    expect(partialArchiveHistory(scope)).toBe(true);
    expect(partialArchiveHistory(scope, other)).toBe(true);
    expect(partialArchiveHistory(scope, here)).toBe(false);
    expect(partialArchiveHistory(scope, 'D:/work/missing')).toBe(false);
    expect(partialArchiveHistory({ ...scope, archived: [local.id], hidden: [visible.id] })).toBe(true);
    for (const bad of [{ ...overview, page: undefined }, { ...overview, workspace_path: other },
      { ...overview, page: { ...page, offset: 200 } }, { ...overview, page: { ...page, older: undefined } },
      { ...overview, sessions: [...overview.sessions.slice(1), overview.sessions[1]!] }]) {
      expect(partialArchiveHistory({ ...scope, source: bad })).toBe(false);
    }
    const complete = localProjectHistory().inventory;
    expect(partialArchiveHistory({ ...complete, source: { ...complete.source, page } })).toBe(false);
  });

  it('discloses incomplete coverage without exposing a hidden match, resolving an ID or restoring', async () => {
    const { props, overview, sessions } = make();
    const hidden = sessions.at(-1)!;
    localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ archived: [hidden.id], hidden: [hidden.id] }));
    await render({ ...props, inventory: { ...props.inventory, hidden: [hidden.id], archived: [hidden.id] } });
    await chooseScope('archived');
    expect(host.textContent).toContain('No archived sessions in this list');
    expect(host.textContent).toContain('Use Show archived in Search');
    const status = button()!.parentElement!.textContent;
    await type(hidden.id);
    expect(host.textContent).not.toContain(hidden.title);
    expect(button()!.parentElement!.textContent).toBe(status);
    await key('Enter');
    expect(props.onBrowseSessions).not.toHaveBeenCalled();
    expect(button()!.getAttribute('aria-description')).toContain('all projects');
    await click('[data-browse-sessions]');
    expect(props.onBrowseSessions).toHaveBeenCalledExactlyOnceWith(null, overview);
    await click('.palette-project-filter');
    await click('.palette-filter-row[data-path="' + other + '"]');
    await click('[data-browse-sessions]');
    expect(props.onBrowseSessions).toHaveBeenLastCalledWith(other, overview);
    expect(props.onPickArchived).not.toHaveBeenCalled();
    expect(props.onUnarchive).not.toHaveBeenCalled();
    expect(invoke).not.toHaveBeenCalled();
    expect(files).not.toHaveBeenCalled();
  });

  it('refuses an old press or changed owner while retaining separate manual archive actions', async () => {
    const { props, overview, sessions } = make();
    const row = sessions[0]!;
    localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ archived: [row.id] }));
    const options = { ...props, archived: [row], inventory: { ...props.inventory, archived: [row.id] } };
    await render(options);
    await chooseScope('archived');
    expect(titles()).toEqual([row.title]);
    await key('Enter');
    expect(props.onPickArchived).not.toHaveBeenCalled();
    await key('ArrowDown');
    await key('Enter');
    expect(props.onPickArchived).toHaveBeenCalledExactlyOnceWith(row, overview);
    await act(async () => { button()!.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true })); });
    await render({ ...options, inventory: { ...options.inventory, source: { ...overview } } });
    await act(async () => { button()!.dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 1 })); });
    await render({ ...options, archiveBlocked: 'Wait' });
    expect(button()).toBeNull();
    await render({ ...options, inventory: { ...options.inventory, board: { ...inventory.board, activeSession: null } } });
    expect(button()).toBeNull();
    await render(options);
    expect(button()).toBeNull();
    expect(props.onBrowseSessions).not.toHaveBeenCalled();
    expect(props.onUnarchive).not.toHaveBeenCalled();
    expect(invoke).not.toHaveBeenCalled();
  });

  it.each(['Escape', 'Browse'])('keeps standalone Archived keyboard actions separate from restore (%s)', async action => {
    const { props, overview, sessions } = make();
    const onOpenSession = vi.fn();
    const absent = sessions.at(-1)!;
    await render({ ...props, mode: 'archived', onOpenSession });
    expect(host.querySelector('.quick-switch-tabs, .palette-unarchive, .palette-project-filter')).toBeNull();
    expect(host.textContent).toContain('No archived sessions in this list');
    expect(input().getAttribute('aria-description')).toContain('Show archived');
    await type(absent.id);
    expect(host.textContent).toContain('No matches in this list');
    expect(host.textContent).not.toContain(absent.title);
    await key('Enter');
    expect(onOpenSession).not.toHaveBeenCalled();
    expect(props.onBrowseSessions).not.toHaveBeenCalled();
    await key('Tab', { shiftKey: true });
    expect(document.activeElement).toBe(button());
    await key('Tab', {}, button()!);
    expect(document.activeElement).toBe(input());
    await key('Tab', { shiftKey: true });
    if (action === 'Escape') {
      await key('Escape', {}, button()!);
      expect(close).toHaveBeenCalledOnce();
      expect(props.onBrowseSessions).not.toHaveBeenCalled();
    } else {
      await key('Enter', {}, button()!);
      await click('[data-browse-sessions]');
      expect(props.onBrowseSessions).toHaveBeenCalledExactlyOnceWith(null, overview);
    }
    expect(props.onPickArchived).not.toHaveBeenCalled();
    expect(props.onUnarchive).not.toHaveBeenCalled();
    expect(files).not.toHaveBeenCalled();
    expect(invoke).not.toHaveBeenCalled();
  });

  it('keeps direct archive restore available and rejects stale or unproven standalone browsing', async () => {
    const { props, overview, sessions } = make();
    const row = sessions[0]!;
    localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ archived: [row.id] }));
    const onOpenSession = vi.fn();
    const options = { ...props, mode: 'archived' as const, onOpenSession, archived: [row],
      inventory: { ...props.inventory, archived: [row.id] } };
    await render(options);
    expect(titles()).toEqual([row.title]);
    await key('Enter');
    expect(onOpenSession).toHaveBeenCalledExactlyOnceWith(row.id);
    await act(async () => { button()!.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true })); });
    await render({ ...options, inventory: { ...options.inventory, source: { ...overview } } });
    await act(async () => { button()!.dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 1 })); });
    for (const patch of [{ loading: true }, { error: true }, { source: { ...overview, page: undefined } }]) {
      await render({ ...options, inventory: { ...options.inventory, ...patch } });
      expect(button()).toBeNull();
    }
    await render({ ...options, projectBlocked: 'Busy' });
    expect(button()).toBeNull();
    await render({ ...options, archiveBlocked: 'Wait' });
    expect(button()).toBeNull();
    await render({ ...options, inventory: { ...options.inventory, board: { ...inventory.board, activeSession: null } } });
    expect(button()).toBeNull();
    await render(options);
    expect(button()).toBeNull();
    expect(props.onBrowseSessions).not.toHaveBeenCalled();
    expect(props.onUnarchive).not.toHaveBeenCalled();
    expect(invoke).not.toHaveBeenCalled();
  });

  it.each(['cancel', 'replaced', 'source', 'owner', 'normal'])(
    'binds the standalone archive press to its original inventory and visible row (%s)', async reason => {
      const { props, overview, sessions } = make();
      const row = sessions[0]!;
      const onOpenSession = vi.fn();
      localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ archived: [row.id] }));
      const options = { ...props, mode: 'archived' as const, onOpenSession, archived: [row],
        inventory: { ...props.inventory, archived: [row.id] } };
      await render(options);
      const option = host.querySelector<HTMLElement>('.palette-session-row')!;
      const dispatch = (event: string) => act(async () => {
        option.dispatchEvent(new MouseEvent(event, { bubbles: true, detail: 1, cancelable: true }));
      });
      await dispatch('pointerdown');
      if (reason === 'cancel') await dispatch('pointercancel');
      if (reason === 'replaced') await render({ ...options, archived: [{ ...row }] });
      if (reason === 'source') await render({ ...options, inventory: { ...options.inventory, source: { ...overview } } });
      if (reason === 'owner') {
        await render({ ...options, inventory: { ...options.inventory, board: { ...inventory.board, activeSession: null } } });
        await render(options);
        expect(titles()).toEqual([]);
      }
      await dispatch('click');
      expect(onOpenSession.mock.calls).toEqual(reason === 'normal' ? [[row.id]] : []);
      expect(props.onUnarchive).not.toHaveBeenCalled();
      expect(invoke).not.toHaveBeenCalled();
    });

  it.each(['local', 'native only', 'legacy', 'revoked', 'invalid', 'superseded', 'wrong receipt', 'denied', 'other focus'])(
    'checks the native owner and preserves the original draft on a refused standalone restore (%s)', async outcome => {
      const { inventory } = localProjectHistory();
      const remoteTarget = rows[3]!;
      const target = outcome === 'local' ? inventory.board.sessions.at(-1)! : remoteTarget;
      const path = outcome === 'local' ? here : other;
      const composer = () => host.querySelector<HTMLTextAreaElement>('.composer-input')!;
      const frames = new Map<number, FrameRequestCallback>();
      let sequence = 0;
      vi.stubGlobal('requestAnimationFrame', (cb: FrameRequestCallback) => { frames.set(++sequence, cb); return sequence; });
      vi.stubGlobal('cancelAnimationFrame', (id: number) => frames.delete(id));
      const paint = () => act(async () => {
        const pending = [...frames.values()];
        frames.clear();
        for (const cb of pending) cb(0);
      });
      let restoring = false;
      let archived = true;
      const save = (hidden = false) => localStorage.setItem(SESSION_STATE_STORAGE_KEY,
        JSON.stringify({ archived: [target.id], hidden: hidden ? [target.id] : [] }));
      if (outcome !== 'native only') save();
      invoke.mockImplementation(async (name: string) => {
        switch (name) {
          case 'bootstrap': return snapshot({ workspace_path: here, session: local,
            sessions: outcome === 'local' ? [local, ...inventory.board.sessions] : [local],
            messages: [userMessage(MESSAGE_ID, 'Original', NOW, local.id)] });
          case 'get_home_overview': return outcome === 'local' ? inventory.source : { ...source, sessions: [local, remoteTarget] };
          case 'list_projects': return groups;
          case 'get_session_archives':
            if (restoring && outcome === 'invalid') return null;
            if (restoring && outcome === 'superseded') save(true);
            if (restoring && outcome === 'revoked') archived = false;
            return outcome === 'legacy' && archived ? {} : { [target.id]: archived };
          case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
          case 'pending_questions': case 'pending_secret_requests': case 'list_empty_sessions': return [];
          case 'open_session_anywhere': {
            if (outcome === 'other focus') throw new Error('Unavailable');
            const actual = outcome === 'wrong receipt' ? { ...target, created_at: target.created_at + 1 } : target;
            return snapshot({ workspace_path: path, session: actual, sessions: [actual],
              messages: [userMessage(MESSAGE_ID, 'Restored', NOW, target.id)] });
          }
          case 'replay_session_archives':
            if (outcome === 'denied') return false;
            archived = false;
            return true;
          default: throw new Error('Unexpected IPC ' + name);
        }
      });
      await act(async () => root.render(createElement(App)));
      await paint();
      const field = composer();
      await act(async () => {
        Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(field, 'Original draft 雪');
        field.dispatchEvent(new Event('input', { bubbles: true }));
        field.focus();
        field.setSelectionRange(2, 7, 'backward');
      });
      await key('k', { ctrlKey: true, shiftKey: true }, window);
      await type('Archived sessions');
      await key('Enter');
      await type(target.title);
      expect(titles()).toEqual([target.title]);
      restoring = true;
      await key('Enter');
      const outside = document.createElement('button');
      if (outcome === 'other focus') { host.append(outside); outside.focus(); }
      await paint();
      const calls = (n: string) => invoke.mock.calls.filter(([name]) => name === n);
      const opens = !['revoked', 'invalid', 'superseded'].includes(outcome);
      const mutates = ['local', 'native only', 'legacy', 'denied'].includes(outcome);
      expect(calls('open_session_anywhere')).toEqual(opens ? [['open_session_anywhere', { sessionId: target.id,
        expectedCreatedAt: target.created_at, expectedWorkspace: path, expectedArchived: outcome === 'legacy' ? 'legacy' : true }]] : []);
      expect(calls('replay_session_archives')).toEqual(mutates ? [['replay_session_archives', {
        expectedWorkspace: path, owners: [[target.id, path, target.created_at]], archived: false,
        ...(outcome === 'legacy' && { expectedArchived: 'legacy' }),
      }]] : []);
      expect(calls('set_session_archived')).toEqual([]);
      // A refusal triggers a fresh read. An explicit false from the
      // other client wins, without a write to that client's decision.
      expect(archived).toBe(!['local', 'native only', 'legacy', 'revoked'].includes(outcome));
      expect(JSON.parse(localStorage.getItem(SESSION_STATE_STORAGE_KEY)!).archived).toEqual(archived ? [target.id] : []);
      if (!mutates) {
        expect(document.activeElement).toBe(outcome === 'other focus' ? outside : field);
        expect(field.value).toBe('Original draft 雪');
        expect([field.selectionStart, field.selectionEnd, field.selectionDirection]).toEqual([2, 7, 'backward']);
      }
    });

  it.each(['Quick switcher', 'Archived command'])('starts the new browser with archived and hidden rows off even when opened above another Search (%s)', async route => {
    const { overview, sessions } = make();
    invoke.mockImplementation(async (name: string) => {
      switch (name) {
        case 'bootstrap': return snapshot({ workspace_path: here, session: local, sessions: [local] });
        case 'get_home_overview': return overview;
        case 'list_projects': return overview.projects;
        case 'get_session_archives': return {};
        case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
        case 'pending_questions': case 'pending_secret_requests': case 'list_empty_sessions': return [];
        default: throw new Error('Unexpected IPC ' + name);
      }
    });
    await act(async () => root.render(createElement(App)));
    await key('f', { ctrlKey: true, shiftKey: true }, window);
    const flags = () => [...host.querySelectorAll('.search-archived-toggle')].map(el => el.getAttribute('aria-pressed'));
    await click('.search-archived-toggle');
    await click('.search-hidden-toggle');
    expect(flags()).toEqual(['true', 'true']);
    if (route === 'Quick switcher') {
      await key('o', { ctrlKey: true }, window);
      await chooseScope('archived');
    } else {
      await key('k', { ctrlKey: true, shiftKey: true }, window);
      await type('Archived sessions');
      expect(active()?.textContent).toContain('Archived sessions');
      await key('Enter');
      expect(host.querySelector('.quick-switch-tabs')).toBeNull();
    }
    await type(sessions.at(-1)!.title);
    await click('[data-browse-sessions]');
    await act(async () => { await vi.advanceTimersByTimeAsync(550); });
    expect(flags()).toEqual(['false', 'false']);
    expect(host.querySelector<HTMLInputElement>('.search-field-input')?.value).toBe('');
    expect(host.querySelector<HTMLSelectElement>('.search-project-select')?.value).toBe('');
    expect(invoke.mock.calls.filter(([name, args]) => name === 'open_session_anywhere' ||
      name === 'replay_session_archives' || (name === 'get_home_overview' && args?.anchor))).toEqual([]);
  });
});

describe.each(['quick', 'all'] as const)('ordinary %s chat picks', mode => {
  const first = { ...local, title: 'Aurora' };
  const second = { ...visible, title: first.title };
  const show = async (onOpenSession: (id: string) => void, entries = [first, second]) =>
    render({ mode, sessions: entries, onOpenSession });

  it.each(['hidden', 'archived'])('keeps Enter off a namesake when a displayed chat becomes %s', async keyName => {
    const openChat = vi.fn();
    await show(openChat);
    await type('Aurora');
    expect(titles()).toEqual(['Aurora', 'Aurora']);
    expect(active()?.title).toContain(here);
    localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ [keyName]: [first.id] }));
    act(() => { window.dispatchEvent(new StorageEvent('storage', { key: SESSION_STATE_STORAGE_KEY })); });
    expect(titles()).toEqual(['Aurora']);
    expect(active()).toBeNull();
    await key('Enter');
    expect(openChat).not.toHaveBeenCalled();
    expect(input().value).toBe('Aurora');
    await key('ArrowDown');
    expect(active()?.title).toContain(other);
    await key('Enter');
    expect(openChat).toHaveBeenCalledExactlyOnceWith(second.id);
  });

  it.each(['focus', 'Enter', 'click'])('withdraws a hidden pick on %s before the storage event arrives', async action => {
    const openChat = vi.fn();
    await show(openChat);
    await type('Aurora');
    await key('ArrowDown');
    const row = active()!;
    expect(row.title).toContain(other);
    localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ hidden: [second.id] }));
    if (action === 'focus') act(() => { window.dispatchEvent(new Event('focus')); });
    if (action === 'click') act(() => row.click());
    else await key('Enter');
    expect(openChat).not.toHaveBeenCalled();
    expect(titles()).toEqual(['Aurora']);
    expect(active()).toBeNull();
    act(() => host.querySelector<HTMLElement>('.palette-session-row')!.click());
    expect(openChat).toHaveBeenCalledExactlyOnceWith(first.id);
  });

  it('replaces the pressed node and requires a fresh pick after recreation or a move', async () => {
    const openChat = vi.fn();
    await show(openChat);
    await type('Aurora');
    const old = active()!;
    const replacement = { ...first, created_at: first.created_at + 1 };
    await show(openChat, [replacement, second]);
    expect(old.isConnected).toBe(false);
    act(() => old.click());
    expect(active()).toBeNull();
    await key('Enter');
    await key('ArrowDown');
    await show(openChat, [{ ...replacement, workspace_path: other }, second]);
    expect(active()).toBeNull();
    await key('Enter');
    expect(openChat).not.toHaveBeenCalled();
    await key('ArrowDown');
    await key('Enter');
    expect(openChat).toHaveBeenCalledExactlyOnceWith(first.id);
  });
});

describe('project chat browsing in the desktop switcher', () => {
  it.each(['quick', 'all'] as const)('routes exact %s picks through the guarded owner and never reassigns stale Enter', async (mode) => {
    const onOpenSession = vi.fn();
    const note = { ...visible, title: 'See @session:' + local.id };
    const options = { mode, sessions: [note, local], onOpenSession, pinnedIds: [note.id] };
    await render(options);
    await type('@session:' + local.id);
    expect(titles()).toEqual(['Local', note.title]);
    expect(active()?.textContent).toContain('ID match');
    await act(async () => { await vi.advanceTimersByTimeAsync(400); });
    expect(files).not.toHaveBeenCalled();
    await key('Enter');
    expect(pick).toHaveBeenCalledWith(local, source);
    await render({ ...options, sessions: [note], inventory: { ...inventory, hidden: [local.id] } });
    expect(titles()).toEqual([note.title]);
    expect(active()).toBeNull();
    await key('Enter');
    expect(onOpenSession).not.toHaveBeenCalled();
    expect(pick).toHaveBeenCalledTimes(1);
    await key('ArrowDown');
    await key('Enter');
    expect(onOpenSession).toHaveBeenCalledWith(note.id);
    expect(invoke).not.toHaveBeenCalled();
  });

  it('finds only the exact selected project’s visible chats, without another request', async () => {
    await render();
    await drill();
    for (const text of [local.id, rows[3]!.id, rows[4]!.id, rows[5]!.id, visible.id.slice(0, 8)]) {
      await type(text);
      expect(titles()).toEqual([]);
    }
    await type(visible.id);
    expect(titles()).toEqual(['Visible']);
    await type('@session:' + muted.id);
    expect(titles()).toEqual(['Muted']);
    await key('Enter');
    expect(pick).toHaveBeenCalledWith(muted, source);
    expect(invoke.mock.calls).toEqual([['get_home_overview', { workspace: other }]]);
    expect(files).not.toHaveBeenCalled();
    await render({ inventory: { ...inventory, source: { ...source, sessions: [muted, muted] } } });
    expect(titles()).toEqual([]);
  });

  it('preserves normal Enter, returns to the query and exact duplicate name, and filters only visible titles', async () => {
    await render();
    await type('app');
    input().setSelectionRange(1, 3, 'backward');
    await drill();
    expect(host.querySelector('.palette-project-path')?.textContent).toBe(other);
    expect(titles()).toEqual(['Visible', 'Muted']);
    expect(input().value).toBe('');
    expect(document.activeElement).toBe(input());
    await type('Muted');
    await act(async () => { await vi.advanceTimersByTimeAsync(400); });
    expect(files).not.toHaveBeenCalled();
    expect(titles()).toEqual(['Muted']);
    await key('Enter');
    expect(pick).toHaveBeenCalledWith(muted, source);
    expect(invoke.mock.calls).toEqual([['get_home_overview', { workspace: other }]]);
    expect(open).not.toHaveBeenCalled();
    await key('Escape');
    expect(close).not.toHaveBeenCalled();
    expect(input().value).toBe('app');
    expect([input().selectionStart, input().selectionEnd, input().selectionDirection]).toEqual([1, 3, 'backward']);
    expect(active()?.dataset.path).toBe(other);
    await key('Enter');
    expect(open).toHaveBeenCalledWith(other);
    await key('Escape');
    expect(close).toHaveBeenCalledTimes(1);
  });

  it('backs out of a deliberately empty project field without deleting the restored selection', async () => {
    await render();
    await type('app');
    input().setSelectionRange(1, 3, 'backward');
    await drill();
    const path = () => host.querySelector('.palette-project-path')?.textContent;
    expect(path()).toBe(other);
    await type(' ');
    await key('Backspace');
    expect(path()).toBe(other);
    await type('');
    for (const init of [{ shiftKey: true }, { metaKey: true }, { ctrlKey: true }, { altKey: true },
      { isComposing: true }, { keyCode: 229 }, { repeat: true }]) {
      await key('Backspace', init);
      expect(path()).toBe(other);
    }
    expect(input().getAttribute('aria-keyshortcuts')).toContain('Backspace');
    await key('Backspace');
    expect(path()).toBeUndefined();
    const held = new KeyboardEvent('keydown', { key: 'Backspace', repeat: true, bubbles: true, cancelable: true });
    await act(async () => { input().dispatchEvent(held); });
    expect(held.defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(input());
    expect(active()?.dataset.path).toBe(other);
    expect([input().value, input().selectionStart, input().selectionEnd, input().selectionDirection])
      .toEqual(['app', 1, 3, 'backward']);
    expect(open).not.toHaveBeenCalled();
    expect(close).not.toHaveBeenCalled();
    expect(pick).not.toHaveBeenCalled();
    await key('Escape');
    expect(close).toHaveBeenCalledOnce();
  });

  it('never transfers a section pick to a replacement file, session owner or unrelated command', async () => {
    const onCommand = vi.fn();
    const onOpenSession = vi.fn();
    const onOpenFile = vi.fn();
    const options = { mode: 'all' as const, commands: [{ id: 'home' as const, label: 'Home', description: '', keywords: [] }],
      onCommand, onOpenSession, onOpenFile };
    const file = { name: 'a', path: 'src/a', dir: 'src' };
    await render({ ...options, recentFiles: [file] });
    await key('ArrowDown', { altKey: true });
    expect(active()?.getAttribute('aria-label')).toBe(file.path);
    await render({ ...options, recentFiles: [{ ...file, path: 'src/b' }] });
    expect(active()).toBeNull();
    await key('Enter');
    await key('ArrowUp', { altKey: true });
    expect(active()?.textContent).toContain('Local');
    await render({ ...options, sessions: [{ ...local, created_at: local.created_at + 1 }] });
    expect(active()).toBeNull();
    await key('Enter');
    await key('ArrowUp', { altKey: true });
    await render({ ...options, sessions: [{ ...local, created_at: local.created_at + 1, workspace_path: other }] });
    expect(active()).toBeNull();
    await key('Enter');
    expect(onOpenFile).not.toHaveBeenCalled();
    expect(onOpenSession).not.toHaveBeenCalled();
    expect(onCommand).not.toHaveBeenCalled();
    await key('ArrowDown', { altKey: true });
    await key('Enter');
    expect(onCommand).toHaveBeenCalledExactlyOnceWith('home');
    await render({ ...options, commands: [{ ...options.commands[0]!, disabled: true }] });
    expect(active()).toBeNull();
    await key('Enter');
    expect(onCommand).toHaveBeenCalledOnce();
    expect(onOpenSession).not.toHaveBeenCalled();
  });

  it('keeps Tab for the visible controls and ignores composing, modified and repeated drill attempts', async () => {
    await render({ mode: 'projects' });
    act(() => { input().dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
    await key('Enter', { altKey: true });
    act(() => { input().dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
    await key('Enter', { altKey: true, repeat: true });
    await key('Enter', { altKey: true, ctrlKey: true });
    await key('Enter', { altKey: true, isComposing: true });
    expect(host.querySelector('.palette-project-path')).toBeNull();
    expect(open).not.toHaveBeenCalled();
    await key('Tab');
    expect(document.activeElement?.getAttribute('aria-label')).toBe('Browse chats in ' + here);
    await click('.palette-project-action');
    expect(titles()).toEqual(['Local']);
    expect(invoke).not.toHaveBeenCalled();
    await key('Tab', { shiftKey: true });
    expect(document.activeElement?.getAttribute('aria-label')).toBe('Back to projects');
    await key('Escape', {}, document.activeElement!);
    expect(document.activeElement).toBe(input());
    await click('.palette-project-row[data-path="D:/work/app"] .palette-project-drill');
    expect(titles()).toEqual(['Visible', 'Muted']);
    expect(open).not.toHaveBeenCalled();
  });

  it('drops late metadata and refuses to broaden a removed project', async () => {
    let finish!: () => void;
    invoke.mockImplementationOnce(() => new Promise((resolve) => { finish = () => resolve(remote); }));
    await render();
    await drill();
    expect(host.textContent).toContain('Loading recent chats');
    await key('Escape');
    await key('ArrowUp');
    await key('Enter', { altKey: true });
    expect(titles()).toEqual(['Local']);
    await act(async () => finish());
    expect(titles()).toEqual(['Local']);
    await render({ projects: projects.slice(1) });
    expect(titles()).toEqual([]);
    expect(host.textContent).toContain('no longer available');
    await key('Enter');
    expect(pick).not.toHaveBeenCalled();
  });

  it('rejects nested or mixed responses. Retry retains the project and a replaced chat never inherits Enter', async () => {
    invoke.mockResolvedValueOnce({ ...remote, sessions: [{ ...visible, parent_id: 'worker' }, ...rows.slice(2)] });
    await render();
    await drill();
    expect(titles()).toEqual([]);
    expect(host.textContent).toContain('Could not load recent chats');
    await click('.palette-empty-clear');
    expect(titles()).toEqual(['Visible', 'Muted']);
    expect(active()?.textContent).toContain('Visible');
    const newer = { ...visible, created_at: visible.created_at + 1 };
    await render({ inventory: { ...inventory, source: { ...source, sessions: [local, newer, ...rows.slice(2)] } } });
    expect(active()).toBeNull();
    await key('Enter');
    expect(pick).not.toHaveBeenCalled();
    await key('ArrowDown');
    await key('Enter');
    expect(pick.mock.calls[0]?.[0]).toEqual(newer);
  });

  it.each([true, false])('opens only an explicitly chosen owner and respects an external hide (%s)', async (hide) => {
    localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({
      hidden: inventory.hidden, muted: [muted.id], archived: inventory.archived,
    }));
    invoke.mockImplementation(async (name: string, args?: { workspace?: string }) => {
      switch (name) {
        case 'bootstrap': return snapshot({ workspace_path: here, session: local, sessions: [local] });
        case 'get_home_overview': return args?.workspace ? remote : source;
        case 'list_projects': return groups;
        case 'open_session_anywhere': return snapshot({ workspace_path: other, session: muted, sessions: [muted],
          messages: [userMessage(MESSAGE_ID, 'Chosen', NOW, muted.id)] });
        case 'get_session_archives': return {};
        case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
        case 'pending_questions': case 'pending_secret_requests': case 'list_empty_sessions': return [];
        default: throw new Error('Unexpected IPC ' + name);
      }
    });
    await act(async () => root.render(createElement(App)));
    await key('o', { ctrlKey: true }, window);
    await drill();
    expect(titles()).toContain('Muted');
    expect(titles()).not.toContain('Archived');
    expect(titles()).not.toContain('Hidden');
    await type('Muted');
    const opened = () => invoke.mock.calls.filter(([name]) => name === 'open_session_anywhere');
    expect(opened()).toEqual([]);
    if (hide) localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ hidden: [muted.id] }));
    await key('Enter');
    expect(opened()).toEqual(hide ? [] : [['open_session_anywhere', {
      sessionId: muted.id, expectedWorkspace: other, expectedCreatedAt: muted.created_at,
    }]]);
  });
});

describe('pasted session identity', () => {
  const uuid = 'a0000001-d111-4eea-8111-123456789abc';
  const target = { ...local, id: uuid };
  const copy = { ...visible, title: uuid };
  const repeated = { ...source, sessions: [target, copy] };
  const complete = {
    ...inventory, source: repeated, board: { ...inventory.board, sessions: [target], activeSession: target },
  };

  it.each(['quick', 'all', 'sessions'] as const)(
    'accepts only the exact live owner on Enter for a bare copied UUID in %s', async mode => {
      const onOpenSession = vi.fn();
      const settings = { mode, sessions: [copy, target], pinnedIds: [copy.id], inventory: complete, onOpenSession };
      await render(settings);
      await type(' ' + uuid.toUpperCase() + '  ');
      await act(async () => { await vi.advanceTimersByTimeAsync(400); });
      expect(active()?.textContent).toContain('ID match');
      expect(titles()).toEqual([target.title, copy.title]);
      await key('Enter');
      expect(pick).toHaveBeenCalledExactlyOnceWith(target, repeated);
      for (const patch of [{ hidden: [uuid] }, { pending: [uuid] }, { loading: true }, { error: true },
        { source: { ...repeated, sessions: [target, target, copy] } }]) {
        await render({ ...settings, inventory: { ...complete, ...patch } });
        await type(uuid);
        expect(active()).toBeNull();
        await key('Enter');
      }
      expect(pick).toHaveBeenCalledTimes(1);
      expect(onOpenSession).not.toHaveBeenCalled();
      expect(files).not.toHaveBeenCalled();
    },
  );

  it.each(['quick', 'all', 'sessions'] as const)(
    'keeps a UUID namesake out of implicit Enter and available by deliberate selection in %s', async mode => {
      const onOpenSession = vi.fn();
      await render({ mode, sessions: [copy], onOpenSession });
      await type(uuid);
      await act(async () => { await vi.advanceTimersByTimeAsync(500); });
      expect(titles()).toEqual([uuid]);
      const row = host.querySelector('.palette-session-row')!;
      expect(row.textContent).toContain('Text match');
      expect(row.textContent).not.toContain('ID match');
      expect(input().getAttribute('aria-description')).toContain('No result selected');
      expect(host.querySelector('.palette-footer')?.textContent).toContain('choose a result');
      await act(async () => { row.dispatchEvent(new MouseEvent('mousemove', { bubbles: true })); });
      expect(active()).toBeNull();
      await key('Enter');
      await key('Enter', { repeat: true });
      expect(onOpenSession).not.toHaveBeenCalled();
      expect(pick).not.toHaveBeenCalled();
      expect(files).not.toHaveBeenCalled();
      await key('ArrowDown');
      expect(input().getAttribute('aria-description') ?? '').not.toContain('No result selected');
      await key('Enter');
      expect(onOpenSession).toHaveBeenCalledExactlyOnceWith(copy.id);
      await type(' ' + uuid);
      await click('.palette-session-row');
      expect(onOpenSession.mock.calls).toEqual([[copy.id], [copy.id]]);
    },
  );

  it('respects a scoped project even when a namesake there points at another project’s ID', async () => {
    const moved = { ...visible, title: local.id };
    invoke.mockResolvedValueOnce({ ...remote, sessions: [moved, ...remote.sessions.slice(1)] });
    await render();
    await drill();
    await type(local.id);
    expect(active()).toBeNull();
    expect(titles()).toEqual([local.id]);
    await key('Enter');
    expect(pick).not.toHaveBeenCalled();
    await click('.palette-session-row');
    expect(pick).toHaveBeenCalledExactlyOnceWith(moved, source);
    await type(muted.id);
    expect(active()?.textContent).toContain('ID match');
    await key('Enter');
    expect(pick).toHaveBeenLastCalledWith(muted, source);
    expect(files).not.toHaveBeenCalled();
  });

  it('cancels a stale file response on pasting a complete ID and leaves file fragments searchable', async () => {
    let resolve!: (rows: { name: string; path: string; dir: string }[]) => void;
    const searchFiles = vi.fn(() => new Promise<{ name: string; path: string; dir: string }[]>(done => { resolve = done; }));
    const onOpenFile = vi.fn();
    await render({ sessions: [], searchFiles, onOpenFile });
    await type(uuid.slice(0, 15));
    await act(async () => { await vi.advanceTimersByTimeAsync(400); });
    expect(searchFiles).toHaveBeenCalledTimes(1);
    await type(uuid);
    await act(async () => { resolve([{ name: uuid, path: uuid, dir: '' }]); await vi.advanceTimersByTimeAsync(450); });
    expect(searchFiles).toHaveBeenCalledTimes(1);
    expect(host.querySelector('.palette-file-row')).toBeNull();
    expect(active()).toBeNull();
    await key('Enter');
    expect(onOpenFile).not.toHaveBeenCalled();
    await type(uuid + '.txt');
    await act(async () => { await vi.advanceTimersByTimeAsync(450); });
    expect(searchFiles).toHaveBeenCalledTimes(2);
  });

  it.each(['quick', 'all', 'sessions'] as const)(
    'never defaults to a note or impersonator in %s and keeps explicit note search available', async mode => {
      const token = '@session:' + local.id;
      const impostor = { ...visible, title: token };
      const note = { ...muted, title: 'See ' + token };
      const onOpenSession = vi.fn();
      await render({ mode, sessions: [impostor, note], onOpenSession });
      await type(token);
      expect(titles()).toEqual([note.title]);
      const row = host.querySelector('.palette-session-row')!;
      await act(async () => { row.dispatchEvent(new MouseEvent('mousemove', { bubbles: true })); });
      expect(active()).toBeNull();
      await key('Enter');
      await key('Enter', { repeat: true });
      expect(onOpenSession).not.toHaveBeenCalled();
      expect(pick).not.toHaveBeenCalled();
      expect(open).not.toHaveBeenCalled();
      await key('ArrowDown');
      expect(active()?.textContent).toContain('See ');
      await key('Enter');
      expect(onOpenSession).toHaveBeenCalledExactlyOnceWith(note.id);
      expect(files).not.toHaveBeenCalled();
    },
  );

  it('keeps pasted references scoped to the selected project, including pending and hidden targets', async () => {
    const ids = [local.id, rows[4]!.id, rows[5]!.id];
    const impostors = ids.map((id, i) => ({
      ...visible, id: '97777777-1111-4111-8111-11111111111' + i, title: '@session:' + id,
    }));
    const sessions = [...remote.sessions, ...impostors];
    invoke.mockResolvedValueOnce({ ...remote, sessions, projects: [{ ...groups[1]!, session_count: sessions.length }] });
    await render();
    await drill();
    expect(titles()).toEqual(expect.arrayContaining(['Muted', ...impostors.map(row => row.title)]));
    for (const row of impostors) {
      await type(row.title);
      expect(titles()).toEqual([]);
      expect(active()).toBeNull();
      await key('ArrowDown');
      await key('Enter');
    }
    expect(pick).not.toHaveBeenCalled();
    await type('@session:' + muted.id);
    expect(active()?.textContent).toContain('Muted');
    expect(active()?.textContent).toContain('ID match');
    await key('Enter');
    expect(pick).toHaveBeenCalledExactlyOnceWith(muted, source);
    expect(files).not.toHaveBeenCalled();
  });

  it('blocks an older Enter before an edit is committed or after a replacement owner arrives', async () => {
    const before = '@session:' + local.id;
    const later = { ...local, created_at: local.created_at + 1 };
    await render();
    await type(before);
    expect(active()?.textContent).toContain('ID match');
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set?.call(input(), '@session:' + visible.id);
    await key('Enter');
    expect(pick).not.toHaveBeenCalled();
    await render({ sessions: [later], inventory: {
      ...inventory, source: { ...source, sessions: [later] }, board: { ...inventory.board, sessions: [later], activeSession: later },
    } });
    expect(active()).toBeNull();
    await key('Enter');
    expect(pick).not.toHaveBeenCalled();
    await key('ArrowDown');
    await key('Enter');
    expect(pick.mock.calls[0]?.[0]).toBe(later);
  });
});

describe('Command palette scrolled projects and sessions', () => {
  const list = () => host.querySelector<HTMLElement>('.palette-list')!;
  const scroll = () => act(() => { list().dispatchEvent(new Event('scroll')); });
  const hide = (row: HTMLElement) => {
    row.getBoundingClientRect = () => ({ top: -56, bottom: -20 } as DOMRect);
  };

  it('does not browse a hidden project with Alt+Enter and keeps a deliberate click available', async () => {
    await render({ mode: 'projects' });
    const choices = [...host.querySelectorAll<HTMLElement>('.palette-project-row')];
    expect(active()).toBe(choices[0]);
    hide(choices[0]);
    await key('Enter', { altKey: true });
    expect(host.querySelector('.palette-project-path')).toBeNull();
    scroll();
    await key('Enter', { altKey: true });
    await key('Enter');
    expect(active()).toBeNull();
    expect(input().getAttribute('aria-keyshortcuts')).toBeNull();
    expect(invoke).not.toHaveBeenCalled();
    expect(open).not.toHaveBeenCalled();
    await key('ArrowDown', { isComposing: true });
    expect(active()).toBeNull();
    await key('ArrowDown');
    expect(active()).toBe(choices[1]);
    expect(invoke).not.toHaveBeenCalled();
    await key('Enter', { altKey: true });
    expect(host.querySelector('.palette-project-path')?.textContent).toBe(other);
    await key('Escape');
    await click('.palette-project-row[data-path="' + other + '"]');
    expect(open).toHaveBeenCalledExactlyOnceWith(other);
  });

  it('keeps session activation disarmed across a refresh and respects a changed visibility decision', async () => {
    const all = [local, visible, muted];
    const scope = { ...inventory, source: { ...source, sessions: all } };
    await render({ sessions: all, inventory: scope });
    await chooseScope('sessions');
    const before = active()!;
    expect(before.textContent).toContain('Local');
    hide(before);
    scroll();
    await render({ sessions: all.slice(1), inventory: { ...scope, hidden: [local.id] } });
    expect(before.isConnected).toBe(false);
    await key('Enter');
    expect(active()).toBeNull();
    expect(pick).not.toHaveBeenCalled();
    await key('ArrowUp');
    expect(active()?.textContent).toContain('Muted');
    await render({ sessions: [visible], inventory: { ...scope, hidden: [local.id, muted.id] } });
    await key('Enter');
    expect(pick).not.toHaveBeenCalled();
    expect(active()).toBeNull();
    expect(document.activeElement).toBe(input());
    await click('.palette-session-row');
    expect(pick).toHaveBeenCalledExactlyOnceWith(visible, scope.source);
  });
});

describe('Exact project paths', () => {
  const prefix = { ...projects[0]!, name: 'Work', path: 'D:/work/app-old' };
  const target = { ...projects[1]!, name: 'Work' };
  const listed = [prefix, target];
  const literal = { ...local, title: other };
  const controls = {
    sessions: [literal], projects: listed, onOpenMessage: vi.fn(), workspacePath: here,
  };

  it.each(['quick', 'projects'] as const)('orders the matching root before extensions and chat titles in %s', async mode => {
    await render({ ...controls, mode });
    for (const text of [other, 'D:\\work\\app\\', 'd:/WORK\\App/']) {
      await type(text);
      await act(async () => { await vi.advanceTimersByTimeAsync(500); });
      expect(active()?.title).toBe(other);
      expect(host.querySelector<HTMLElement>('.palette-project-row')?.title).toBe(other);
      await key('Enter');
      expect(open).toHaveBeenLastCalledWith(other);
      expect(files).not.toHaveBeenCalled();
    }
    expect(open).toHaveBeenCalledTimes(3);
    await type(other);
    await key('ArrowDown');
    expect(active()?.title).toBe(prefix.path);
    await key('Enter');
    expect(open).toHaveBeenLastCalledWith(prefix.path);
  });

  it('waits after loss or replacement of the exact result, including before later searches', async () => {
    const session = vi.fn();
    await render({ ...controls, onOpenSession: session });
    await type(other);
    expect(active()?.title).toBe(other);
    for (const rows of [[prefix], [prefix, { ...target, path: 'D:/work/APP' }]]) {
      await render({ ...controls, onOpenSession: session, projects: rows });
      await act(async () => { await vi.advanceTimersByTimeAsync(400); });
      expect(active()).toBeNull();
      await key('Enter');
      await key('Enter', { altKey: true });
    }
    expect(files).not.toHaveBeenCalled();
    expect(open).not.toHaveBeenCalled();
    expect(session).not.toHaveBeenCalled();
    await key('ArrowDown');
    await key('Enter');
    expect(open).toHaveBeenCalledWith('D:/work/APP');
    await render({ projects: listed });
    await type('app-old');
    await act(async () => { await vi.advanceTimersByTimeAsync(400); });
    expect(files).toHaveBeenCalledTimes(1);
  });

  it('ignores a colliding Windows fold or a disabled target without handing Enter to a title', async () => {
    const session = vi.fn();
    await render({ ...controls, onOpenSession: session, projects: [...listed, { ...target, path: 'D:/work/APP' }] });
    await type('d:\\work\\App');
    expect(active()).toBeNull();
    await key('Enter');
    await key('ArrowDown');
    await key('Enter');
    expect(open).toHaveBeenCalledTimes(1);
    await type(other);
    expect(active()?.title).toBe(other);
    await render({ ...controls, onOpenSession: session, projectBlocked: 'Busy' });
    expect(active()).toBeNull();
    await key('Enter');
    await act(async () => { await vi.advanceTimersByTimeAsync(400); });
    expect(session).not.toHaveBeenCalled();
    expect(open).toHaveBeenCalledTimes(1);
    expect(files).not.toHaveBeenCalled();
  });

  it('does not infer a different Unix path from case folding or retain a pick across owners', async () => {
    const path = '/work/Case';
    const entries = [{ ...prefix, path: path + '-extended' }, { ...target, path }];
    await render({ ...controls, projects: entries });
    await type(path.toLowerCase());
    expect(active()).toBeNull();
    await key('Enter');
    await type(path);
    expect(active()?.title).toBe(path);
    const activeSession = { ...local, created_at: local.created_at + 1 };
    await render({ ...controls, projects: entries, inventory: { ...inventory, board: { ...inventory.board, activeSession } } });
    expect(active()).toBeNull();
    await key('Enter');
    expect(open).not.toHaveBeenCalled();
    await act(async () => { await vi.advanceTimersByTimeAsync(450); });
    expect(files).not.toHaveBeenCalled();
  });

  it('narrows to the verified path in the filter and keeps the saved query', async () => {
    const peers = [...projects, prefix];
    const info = { ...inventory, source: {
      ...source, projects: [...groups, { ...groups[0]!, path: prefix.path }],
    } };
    await render({ inventory: info, projects: peers });
    await chooseScope('sessions');
    await type('Visible project:D:/work\\app');
    expect(active()?.dataset.path).toBe(other);
    await key('Enter');
    expect(input().value).toBe('Visible');
    expect(titles()).toEqual(['Visible']);
    expect(open).not.toHaveBeenCalled();
    expect(files).not.toHaveBeenCalled();
  });

  it('supports spaces in the explicit picker, leaves extra path matches reachable and restores Escape', async () => {
    const spaced = 'D:/Work Zone/App 雪';
    const rows = [projects[0]!, { ...prefix, path: spaced + '-old' }, { ...target, path: spaced }];
    const info = { ...inventory, source: {
      ...source, projects: rows.map(({ name, path }) => ({ name, path, session_count: 1, updated_at: NOW })),
    } };
    await render({ inventory: info, projects: rows });
    await type('Bug');
    await click('.palette-project-filter');
    await type('D:\\Work Zone\\App 雪\\');
    expect(active()?.dataset.path).toBe(spaced);
    await type(spaced);
    expect(active()?.dataset.path).toBe(spaced);
    await key('ArrowDown');
    expect(active()?.dataset.path).toBe(spaced + '-old');
    await key('Escape');
    expect(input().value).toBe('Bug');
    expect(open).not.toHaveBeenCalled();
  });

  it('accepts a whole pasted project: path with spaces, never a replacement alias after refresh', async () => {
    const spaced = 'D:/Work Zone/App 雪';
    const peer = { ...prefix, name: 'Alias', path: spaced + '-old' };
    const folder = { ...target, path: spaced };
    const list = [projects[0]!, peer, folder];
    const info = { ...inventory, source: {
      ...source, projects: list.map(({ name, path }) => ({ name, path, session_count: 1, updated_at: NOW })),
    } };
    await render({ inventory: info, projects: list });
    await type('project:D:\\Work Zone\\App 雪');
    expect(active()?.dataset.path).toBe(spaced);
    await render({ inventory: info, projects: [projects[0]!, peer] });
    expect(active()).toBeNull();
    await key('Enter');
    expect(input().value).toBe('project:D:\\Work Zone\\App 雪');
    expect(host.querySelector('.palette-filter-row')?.getAttribute('data-path')).toBe(peer.path);
    await key('Escape');
    expect(input().value).toBe('');
    expect(files).not.toHaveBeenCalled();
    expect(open).not.toHaveBeenCalled();
  });
});

describe('Copied full paths in file-capable palettes', () => {
  const file = { path: 'src/Case Name 雪.ts', name: 'Case Name 雪.ts', dir: 'src' };
  const neighbor = { ...file, path: 'older/' + file.path, dir: 'older/src' };
  const full = here + '/' + file.path;
  const native = full.replaceAll('/', '\\');
  const openFile = vi.fn();
  const onSession = vi.fn();
  const command = vi.fn();
  const lookup = vi.fn(async () => [neighbor, file]);
  const controls: Partial<ComponentProps<typeof CommandPalette>> = {
    workspacePath: here, onOpenFile: openFile, onOpenMessage: vi.fn(), onOpenSession: onSession,
    onCommand: command, searchFiles: lookup,
    sessions: [{ ...local, title: full }],
    commands: [{ id: 'settings', label: full, description: 'A command with the same name', keywords: ['/todos'] }],
  };
  const tick = () => act(async () => { await vi.advanceTimersByTimeAsync(400); });
  const listed = () => [...host.querySelectorAll<HTMLElement>('.palette-file-row')].map(el => el.title);

  it.each(['quick', 'all'] as const)('resolves only the exact row ahead of commands and chats in %s', async mode => {
    await render({ ...controls, mode });
    await type(full);
    expect(active()).toBeNull();
    await key('Enter');
    await tick();
    expect(lookup).toHaveBeenCalledExactlyOnceWith(file.path, 8);
    expect(listed()).toEqual([file.path]);
    expect(active()?.title).toBe(file.path);
    expect(host.querySelector('.palette-row')).toBe(active());
    await key('Enter');
    expect(openFile).toHaveBeenCalledExactlyOnceWith(file.path);
    expect(onSession).not.toHaveBeenCalled();
    expect(command).not.toHaveBeenCalled();
    await type(native + ':23:4');
    await tick();
    expect(lookup).toHaveBeenCalledOnce();
    expect(input().value).toBe(native + ':23:4');
    expect(active()?.textContent).toContain('Line 23, column 4');
    await key('Enter');
    expect(openFile).toHaveBeenLastCalledWith(file.path, 23, 4);
    await type(full);
    await tick();
    await key('ArrowDown');
    await key('Enter');
    if (mode === 'quick') expect(onSession).toHaveBeenCalledWith(local.id);
    else expect(command).toHaveBeenCalledWith('settings');
  });

  it('does not hand Enter to a title after incomplete, mislabeled or stale answers', async () => {
    const noise = Array.from({ length: 8 }, (_, i) => ({ ...file, path: i + '/' + file.name, dir: String(i) }));
    await render(controls);
    await type(full);
    await tick();
    expect(active()?.title).toBe(file.path);
    for (const [index, answer] of [[neighbor], [file, file], [{ ...file, name: 'wrong' }], [file, ...noise]].entries()) {
      lookup.mockResolvedValueOnce(answer);
      await render({ ...controls, watchTick: index + 1 });
      await key('Enter');
      await tick();
      expect(listed()).toEqual([]);
      expect(active()).toBeNull();
      await key('Enter');
    }
    expect(onSession).not.toHaveBeenCalled();
    expect(openFile).not.toHaveBeenCalled();
    expect(command).not.toHaveBeenCalled();
    await click('.palette-session-row');
    expect(onSession).toHaveBeenCalledWith(local.id);
  });

  it('retires a delayed lookup on owner change and does not revive it on return', async () => {
    let finish!: (files: typeof file[]) => void;
    lookup.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
    await render(controls);
    await type(full);
    await tick();
    const next = { ...inventory, board: { ...inventory.board, activeSession: { ...local, created_at: local.created_at + 1 } } };
    await render({ ...controls, inventory: next });
    await act(async () => { finish([file]); });
    await render(controls);
    await tick();
    expect(lookup).toHaveBeenCalledOnce();
    expect(active()).toBeNull();
    expect(listed()).toEqual([]);
    await key('Enter');
    expect(onSession).not.toHaveBeenCalled();
    expect(openFile).not.toHaveBeenCalled();
    await type(native);
    await tick();
    await key('Enter');
    expect(openFile).toHaveBeenCalledWith(file.path);
  });

  it('preserves slash commands even when the current workspace is the filesystem root', async () => {
    const board = { ...inventory.board, workspacePath: '/' };
    await render({ ...controls, mode: 'all', inventory: { ...inventory, board }, workspacePath: '/' });
    await type('/todos');
    await key('Enter');
    expect(command).toHaveBeenCalledExactlyOnceWith('settings');
    expect(openFile).not.toHaveBeenCalled();
  });

  it('prefers an exact literal suffix to a jump, with no automatic transfer after a watcher refresh', async () => {
    const literal = { ...file, path: file.path + '#L3', name: file.name + '#L3' };
    lookup.mockResolvedValueOnce([file, literal]);
    await render(controls);
    await type(full + '#L3');
    await tick();
    expect(listed()).toEqual([literal.path]);
    expect(active()?.getAttribute('aria-description')).toBeNull();
    await key('Enter');
    expect(openFile).toHaveBeenCalledExactlyOnceWith(literal.path);
    await render({ ...controls, watchTick: 1 });
    await tick();
    expect(active()).toBeNull();
    await key('Enter');
    expect(openFile).toHaveBeenCalledOnce();
    await key('ArrowDown');
    await key('Enter');
    expect(openFile).toHaveBeenLastCalledWith(file.path, 3);
  });

  it('never submits an external, unsafe or ownerless path and leaves known projects and explicit commands alone', async () => {
    await render(controls);
    for (const path of ['D:/outside/code.rs', 'C:/work/app-old/src/a.rs', here + '/../outside.rs',
      '\\\\?\\C:\\work\\app\\f.rs', here + '/a/\u202eb.rs', 'file:///etc/hosts']) {
      await type(path);
      await tick();
      await key('Enter');
      expect(active()).toBeNull();
    }
    await render({ ...controls, inventory: undefined, workspacePath: undefined });
    await type(full);
    await tick();
    await key('Enter');
    expect(onSession).not.toHaveBeenCalled();
    expect(command).not.toHaveBeenCalled();
    expect(openFile).not.toHaveBeenCalled();
    await render({ ...controls, projects: [...projects, { ...projects[1]!, path: full }] });
    await type(native);
    await tick();
    await key('Enter');
    expect(open).toHaveBeenCalledWith(full);
    expect(lookup).not.toHaveBeenCalled();
    await type('>' + full);
    await key('Enter');
    expect(command).toHaveBeenCalledWith('settings');
    await type('>/todos');
    await key('Enter');
    expect(command).toHaveBeenCalledTimes(2);
  });
});

it('keeps the original label, disabled choice and exact keyboard action when names fold alike', async () => {
  const onCommand = vi.fn();
  await render({
    mode: 'commands', onCommand,
    commands: [
      { id: 'home', label: 'Trường', description: 'First', keywords: [], disabled: true },
      { id: 'settings', label: 'Trương', description: 'Second', keywords: [] },
    ],
  });
  await type('truong');
  expect(host.textContent).toContain('Trường');
  expect(active()?.textContent).toContain('Trương');
  await key('Enter', { isComposing: true });
  expect(onCommand).not.toHaveBeenCalled();
  await key('Enter');
  expect(onCommand).toHaveBeenCalledExactlyOnceWith('settings');
});

describe('home folder in Projects', () => {
  const home = { id: 'open-home' as const, label: 'Open home folder…', keywords: [], description: 'Review folder' };
  const shortcut = { code: 'KeyN', altKey: true, ctrlKey: true };
  it.each([false, true])('opens only a visible action from the focused root input (mac %s)', async isMac => {
    const run = vi.fn();
    const keys = { ...shortcut, metaKey: isMac, ctrlKey: !isMac };
    await render({ mode: 'projects', onCommand: run, pickerKeymap: effectiveKeymap({}, isMac), commands: [home] });
    input().focus();
    expect(input().getAttribute('aria-keyshortcuts')).toContain(isMac ? 'Meta+Alt+N' : 'Control+Alt+N');
    await key('n', { ...keys, repeat: true });
    await key('n', { ...keys, shiftKey: true });
    await key('n', { ...keys, isComposing: true });
    await key('Dead', keys);
    input().blur();
    await key('n', keys);
    input().focus();
    await type('missing');
    await key('n', keys);
    expect(input().value).toBe('missing');
    expect(run).not.toHaveBeenCalled();
    await type('home');
    await key('n', keys);
    expect(run).toHaveBeenCalledExactlyOnceWith('open-home');
  });

  it('respects quick search, project drill-down, disabled commands and remapped strokes', async () => {
    const run = vi.fn();
    const props = { commands: [home], onCommand: run };
    await render(props);
    input().focus();
    await key('n', shortcut);
    expect(host.querySelector('[aria-label="Open home folder…"]')).toBeNull();
    await chooseScope('projects');
    await render({ ...props, commands: [{ ...home, disabled: true }] });
    input().focus();
    await key('n', shortcut);
    for (const binding of ['Mod+Alt+N', 'Mod+K Mod+Alt+N', 'Mod+Alt+N G']) {
      const map = effectiveKeymap({}, false);
      map.byChord[binding] = 'openProject';
      await render({ ...props, pickerKeymap: map });
      input().focus();
      expect(input().getAttribute('aria-keyshortcuts') ?? '').not.toContain('Control+Alt+N');
      await key('n', shortcut);
    }
    await render(props);
    await drill();
    expect(host.querySelector('[aria-label="Back to projects"]')).not.toBeNull();
    input().focus();
    await key('n', shortcut);
    expect(run).not.toHaveBeenCalled();
  });
});

describe('Add project in the Projects picker', () => {
  const folder = { id: 'open-folder' as const, label: 'Open folder…', description: 'Choose a folder', keywords: [] };
  it.each([false, true])('offers the current single-stroke binding only at the project root (mac %s)', async mac => {
    const run = vi.fn();
    const keys = { code: 'KeyO', metaKey: mac, ctrlKey: !mac };
    const props = { pickerKeymap: effectiveKeymap({}, mac), onCommand: run, commands: [folder] };
    await render({ ...props, mode: 'projects' });
    input().focus();
    expect(input().getAttribute('aria-keyshortcuts')).toContain(mac ? 'Meta+O' : 'Control+O');
    await type('a partial project path');
    for (const extra of [{ repeat: true }, { isComposing: true }, { shiftKey: true }]) await key('o', { ...keys, ...extra });
    await key('Dead', keys);
    await render({ ...props, mode: 'projects', projectBlocked: 'Busy' });
    await key('o', keys);
    await render({ ...props, mode: 'projects', commands: [{ ...folder, disabled: true }] });
    await key('o', keys);
    await render({ ...props, mode: 'projects', pickerKeymap: effectiveKeymap({ openProject: [] }, mac) });
    await key('o', keys);
    expect(run).not.toHaveBeenCalled();
    await render({ ...props, mode: 'projects' });
    input().focus();
    await key('o', keys);
    expect(run).toHaveBeenCalledExactlyOnceWith('open-folder');
    expect(input().value).toBe('a partial project path');
    await type('');
    await drill();
    expect(host.querySelector('[aria-label="Back to projects"]')).not.toBeNull();
    input().focus();
    await key('o', keys);
    expect(run).toHaveBeenCalledOnce();
  });

  it('keeps the project filter in Quick and uses the configured binding in its Projects tab', async () => {
    const run = vi.fn();
    const pickerKeymap = effectiveKeymap({ openProject: ['Mod+Alt+P'] }, true);
    const custom = { metaKey: true, altKey: true, code: 'KeyP' };
    await render({ pickerKeymap, onCommand: run, commands: [folder] });
    input().focus();
    await key('p', custom);
    expect(host.querySelectorAll('.palette-filter-row')).toHaveLength(3);
    await key('Escape');
    await chooseScope('projects');
    input().focus();
    await key('o', { metaKey: true, code: 'KeyO' });
    expect(run).not.toHaveBeenCalled();
    await key('p', custom);
    expect(run).toHaveBeenCalledExactlyOnceWith('open-folder');
  });
});
