// @vitest-environment jsdom
import { act, createElement, type ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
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
