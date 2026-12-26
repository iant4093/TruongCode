// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { TurnCard } from '../components/TurnCard';
import type { FileNavigation } from '../lib/fileNavigation';
import { turnCopyText, type TurnView } from '../lib/ledger';
import { COMPACT } from '../lib/timelineDetail';
import { stateFromSnapshot } from '../lib/workbench';
import {
  assistantMessage, MESSAGE_ID, MESSAGE_ID_2, SESSION_ID, SESSION_ID_2, snapshot,
  textPart, toolCallPart, toolMessage, toolResultPart, userMessage,
} from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));

const id = 'a1000000-1111-4111-8111-111111111111';
const path = 'src/How to 你好.ts';
const patch = (name: string, after: string) =>
  '--- a/' + name + '\n+++ b/' + name + '\n@@ -1 +1 @@\n-before\n+' + after + '\n';
function request(): TurnView {
  const changes = [
    { name: 'apply_patch', call_id: 'patch', diff: [path, 'b', 'c', 'd', 'e', 'f', 'g'].map(p => patch(p, 'after')).join('') },
    { name: 'edit', call_id: 'edit', diff: patch(path, 'latest') },
  ];
  const messages = [
    userMessage(MESSAGE_ID, 'Please edit'),
    assistantMessage(MESSAGE_ID_2, changes.map(row => toolCallPart(row.call_id, row.name, { path: 'mismatch.rs' }))),
    { ...toolMessage(id, changes.map(row => toolResultPart(row.call_id, row.name, 'ok'))),
      tool_changes: changes.map(row => ({ ...row, message_id: MESSAGE_ID_2, result_id: id })) },
    assistantMessage('d0000000-1111-4111-8111-111111111111', [textPart('Done')]),
  ];
  return stateFromSnapshot(snapshot({ messages })).turns[0];
}

const current = vi.fn(() => true);
const open = vi.fn();
const select = vi.fn();
const onResize = vi.fn();
const navigation: FileNavigation = { sessionId: SESSION_ID, workspace: '/work/demo', open, currentTurn: current };
let host: HTMLDivElement;
let root: ReturnType<typeof createRoot>;
let turn: TurnView;
beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('navigator', { platform: 'Win32' });
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  turn = request();
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.unstubAllGlobals();
  expect(invoke).not.toHaveBeenCalled();
  vi.clearAllMocks();
});
const noop = () => {};
function render(view = turn, options = navigation, hidden = false) {
  act(() => root.render(createElement(TurnCard, {
    turn: view, onSelectTool: select, sessionLinks: new Map(), onOpenSessionLink: noop,
    onForkHere: noop, onQuote: noop, onRewindHere: noop, onPromptResize: onResize, navigation: options,
    detail: hidden ? { ...COMPACT, timelineEdits: 'hidden' } : COMPACT,
  })));
}
const toggle = () => host.querySelector<HTMLButtonElement>('.turn-changes-toggle')!;
const rows = (selector = '[data-turn-file]') => [...host.querySelectorAll<HTMLButtonElement>('.turn-changes ' + selector)];
const click = (button: HTMLButtonElement) => act(() => button.click());
const key = (name: string) => act(() => {
  document.activeElement?.dispatchEvent(new KeyboardEvent('keydown', { key: name, bubbles: true, cancelable: true }));
});

it('starts collapsed, shows five files, and supports disclosure, keyboard traversal and return focus without reads', () => {
  const copy = turnCopyText(turn);
  render();
  expect(toggle().getAttribute('aria-expanded')).toBe('false');
  expect(toggle().textContent).toBe('7 files edited+8−8Cumulative');
  expect(toggle().getAttribute('aria-label')).toBe('7 files edited, 8 additions, 8 deletions, cumulative');
  expect(rows()).toHaveLength(0);
  click(toggle());
  expect(rows()).toHaveLength(5);
  expect(rows()[0].title).toBe('Show 2 edits to ' + path);
  expect(rows()[0].textContent).toContain(path);
  expect(rows('[tabindex="0"][data-turn-file]')).toHaveLength(1);
  key('ArrowDown');
  expect(document.activeElement).toBe(rows()[0]);
  click(rows()[0]);
  key('ArrowDown');
  expect(document.activeElement).toBe(rows('[data-turn-edit]')[0]);
  key('ArrowDown');
  expect(document.activeElement).toBe(rows('[data-turn-edit]')[1]);
  key('Escape');
  expect(document.activeElement).toBe(rows()[0]);
  expect(rows('[data-turn-edit]')).toHaveLength(0);
  click(rows('.turn-changes-more')[0]);
  expect(rows()).toHaveLength(7);
  key('End');
  expect(document.activeElement).toBe(rows()[6]);
  key('Home');
  expect(document.activeElement).toBe(rows()[0]);
  key('Escape');
  expect(document.activeElement).toBe(toggle());
  expect(rows()).toHaveLength(0);
  expect(current).not.toHaveBeenCalled();
  expect(open).not.toHaveBeenCalled();
  expect(select).not.toHaveBeenCalled();
  expect(onResize).toHaveBeenCalled();
  expect(turnCopyText(turn)).toBe(copy);
});

it('selects exact recorded tools and checks the current owner for source and Review jumps', () => {
  render();
  click(toggle());
  click(rows()[0]);
  const [earlier, latest] = rows('[data-turn-edit]');
  click(earlier);
  click(latest);
  click(rows()[1]);
  expect(select.mock.calls).toEqual([['patch', turn.tools[0]], ['edit', turn.tools[1]], ['patch', turn.tools[0]]]);
  expect(current).toHaveBeenNthCalledWith(1, turn, turn.tools[0], earlier);
  const [review, file] = rows('li:first-child .icon-button');
  expect(file.title).toBe('Open ' + path + ' at line 1');
  current.mockReturnValueOnce(false);
  click(file);
  expect(open).not.toHaveBeenCalled();
  click(review);
  expect(open).toHaveBeenCalledWith(expect.objectContaining({ kind: 'change', path, text: 'latest' }), review);
  click(file);
  expect(open).toHaveBeenCalledWith({ kind: 'file', path, line: 1 }, file, turn.tools[1]);
  turn.tools[1].diff = patch('other', 'spoof');
  click(latest);
  click(review);
  click(file);
  expect(open).toHaveBeenCalledTimes(2);
  expect(select).toHaveBeenCalledTimes(3);
});

it('clears disclosure and stale callbacks on session, revision or visibility changes', () => {
  render();
  click(toggle());
  const old = rows()[1];
  render(turn, { ...navigation, sessionId: SESSION_ID_2 });
  expect(rows()).toHaveLength(0);
  click(old);
  expect(select).not.toHaveBeenCalled();
  click(toggle());
  render(request());
  expect(rows()).toHaveLength(0);
  render(turn, navigation, true);
  expect(toggle()).toBeNull();
  render(turn, { ...navigation, currentTurn: undefined });
  expect(toggle()).toBeNull();
  render({ ...turn, status: 'streaming' });
  expect(toggle()).toBeNull();
  render({ ...turn, request: null });
  expect(toggle()).toBeNull();
  expect(open).not.toHaveBeenCalled();
});

it('makes incomplete results explicit and preserves access only to complete recorded diffs', () => {
  turn.tools[1].truncated = true;
  render();
  expect(toggle().textContent).toBe('7 files edited+7−7Partial');
  click(toggle());
  expect(host.querySelector('.turn-changes-panel')?.textContent).toContain('Only edits with complete recorded diffs');
  expect(rows('.icon-button')).toHaveLength(0);
  expect(rows('[data-turn-edit]')).toHaveLength(0);
  click(rows()[0]);
  expect(select).toHaveBeenCalledWith('patch', turn.tools[0]);
  expect(open).not.toHaveBeenCalled();
});

it('routes every chosen file to its exact patch or individual edit, including a reused path', () => {
  const inspect = vi.fn();
  act(() => root.render(createElement(TurnCard, {
    turn, onSelectTool: select, onInspectRecorded: inspect, sessionLinks: new Map(), onOpenSessionLink: noop,
    onForkHere: noop, onQuote: noop, onRewindHere: noop, navigation,
  })));
  click(toggle());
  const third = rows()[2];
  click(third);
  expect(inspect).toHaveBeenCalledWith(expect.objectContaining({ tool: turn.tools[0], path: 'c' }), third);
  click(rows()[0]);
  const [earlier, later] = rows('[data-turn-edit]');
  click(earlier);
  click(later);
  expect(inspect).toHaveBeenCalledWith(expect.objectContaining({ tool: turn.tools[0], path }), earlier);
  expect(inspect).toHaveBeenCalledWith(expect.objectContaining({ tool: turn.tools[1], path }), later);
  current.mockReturnValueOnce(false);
  click(later);
  expect(inspect).toHaveBeenCalledTimes(3);
  expect(select).not.toHaveBeenCalled();
  expect(open).not.toHaveBeenCalled();
});

it('reveals an offscreen keyboard or return target without scrolling an already visible row', () => {
  render();
  click(toggle());
  const [a, b] = rows();
  const reveal = vi.fn();
  a.scrollIntoView = b.scrollIntoView = reveal;
  const bounds = (top: number) => new DOMRect(0, top, 80, 30);
  a.closest('ol')!.getBoundingClientRect = () => bounds(0);
  a.getBoundingClientRect = () => bounds(0);
  b.getBoundingClientRect = () => bounds(75);
  key('Home');
  expect(document.activeElement).toBe(a);
  expect(reveal).not.toHaveBeenCalled();
  key('ArrowDown');
  expect(document.activeElement).toBe(b);
  expect(reveal).toHaveBeenCalledExactlyOnceWith({ block: 'nearest', inline: 'nearest' });
  expect(open).not.toHaveBeenCalled();
  expect(select).not.toHaveBeenCalled();
});
