// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { InboxList, type InboxListProps } from '../components/Inbox';
import { buildInboxModel, type InboxInput } from '../lib/inbox';
import type { SessionDto } from '../contract';

const session = (id: string, time: number, parent_id: string | null = null): SessionDto =>
  ({ id, title: id, parent_id, model_id: 'm', mode: 'build', created_at: 1, updated_at: time });
const rows = [session('first', 40), session('second', 5), session('worker', 50, 'first'), session('new', 100)];
const onMenu = vi.fn();
const select = vi.fn();
let host: HTMLElement;
let root: Root;
beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  host = document.body.appendChild(document.createElement('div'));
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.clearAllMocks();
  vi.unstubAllGlobals();
});

const button = (id: string) => host.querySelector<HTMLButtonElement>('.inbox-row[data-session-id="' + id + '"]')!;
const order = () => [...host.querySelectorAll<HTMLElement>('.inbox-group-working .inbox-row')].map(e => e.dataset.sessionId);
function render(running: string[], changes: Partial<InboxInput> = {}, props: Partial<InboxListProps> = {}) {
  const model = buildInboxModel({
    runningSessionIds: running, sessions: rows, overview: null, workspacePath: '/work/a', ...changes,
  });
  act(() => root.render(createElement(InboxList, {
    model, view: 'workbench', ready: true, locked: false, pending: false, activeSessionId: null,
    pendingSessionId: null, sessionMenuId: null, overviewLoading: false, overviewError: null,
    overviewTruncated: false, onSelectSession: select, onOpenSessionMenu: onMenu,
    onOpenNewThreadDraft: vi.fn(), collapsedGroups: [], onToggleGroup: vi.fn(), ...props,
  })));
}

it('pins the focused Working row in native order as activity changes or a session starts', () => {
  render(['first', 'second']);
  const target = button('first');
  target.focus();
  expect(order()).toEqual(['first', 'second']);
  const updated = [session('second', 300), session('new', 400), session('first', 40)];
  render(['first', 'second'], { sessions: updated });
  expect(order()).toEqual(['first', 'second']);
  render(['first', 'second', 'new'], { sessions: updated });
  expect(order()).toEqual(['first', 'second', 'new']);
  expect(button('first')).toBe(target);
  expect(document.activeElement).toBe(target);
  expect(onMenu).not.toHaveBeenCalled();
  expect(select).not.toHaveBeenCalled();
});

it('identifies a working descendant while leaving the root actions and draft intact', () => {
  render(['worker'], {}, { stoppingSessionIds: ['first', 'worker'] });
  const owner = button('first');
  expect(order()).toEqual(['first']);
  expect(button('worker')).toBeNull();
  expect(owner.dataset.workerRunning).toBe('true');
  expect(owner.dataset.running).toBeUndefined();
  expect(owner.dataset.stopping).toBeUndefined();
  expect(owner.textContent).toContain('Worker running');
  expect(owner.title).toContain('Worker running');
  expect(owner.querySelector('.inbox-row-running')?.getAttribute('title')).toBe('Worker running');
  expect(host.textContent).not.toContain('Stopping');
  act(() => owner.click());
  expect(select).toHaveBeenCalledExactlyOnceWith('first');
  act(() => { owner.dispatchEvent(new KeyboardEvent('keydown', { key: 'ContextMenu', bubbles: true })); });
  expect(onMenu).toHaveBeenCalledTimes(1);
  expect(onMenu.mock.calls[0].slice(0, 2)).toEqual(['first', owner]);
  render(['worker'], { drafts: { 'session:first': 'Keep edits' } });
  const draft = host.querySelector('[data-testid=inbox-draft-row-first]')!;
  expect(draft.textContent).toContain('Keep edits');
  expect(draft.textContent).toContain('Worker running');
  expect(draft.hasAttribute('data-running')).toBe(false);
  expect(order()).toEqual([]);
  render(['worker'], {}, { locked: true });
  expect(button('first').disabled).toBe(true);
  render(['worker'], { hiddenIds: ['worker'] });
  expect(order()).toEqual([]);
  expect(button('first').dataset.workerRunning).toBeUndefined();
  render(['worker', 'first'], {}, { stoppingSessionIds: ['first'] });
  expect(button('first').dataset.running).toBe('true');
  expect(button('first').dataset.stopping).toBe('true');
  expect(button('first').textContent).not.toContain('Worker running');
});
