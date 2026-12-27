// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { Inspector } from '../components/Inspector';
import { effectiveKeymap } from '../lib/keymap';
import type { InspectorDiffJump } from '../lib/inspectorDiff';
import type { ToolStepView } from '../lib/ledger';
import { MESSAGE_ID, MESSAGE_ID_2 } from './fixtures';

const paths = ['read me.md', 'src/é/导航.rs', 'third.rs'];
const diff = paths.map((p, i) => '--- a/' + p + '\n+++ b/' + p + '\n@@ -1 +1 @@\n-before\n+after ' + i + '\n').join('');
let root: Root;
let host: HTMLElement;
let anchor: HTMLButtonElement;
let tool: ToolStepView;
let available: boolean;
const get = (selector: string) => host.querySelector<HTMLElement>(selector)!;
const heading = (index: number) => get('[data-inspector-file="' + index + '"]');
const panel = () => get('[data-dock-panel="inspector"]');
const nav = () => get('[data-inspector-files]');
const title = () => nav().querySelector('bdi')!.textContent;
const click = (node: HTMLElement) => act(() => { node.focus(); node.click(); });
const press = (key: string, options: KeyboardEventInit = {}) => {
  const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...options });
  act(() => { document.activeElement?.dispatchEvent(event); });
  return event.defaultPrevented;
};
const jump = (index: number): InspectorDiffJump => ({
  scope: 'primary', token: Symbol(), anchor: new WeakRef(anchor),
  edit: { tool, path: paths[index], current: () => true, kind: 'modified', additions: 1, deletions: 1 },
});
function render(diffJump?: InspectorDiffJump, step = tool, scope = 'primary', open = true, showReadRequests = false) {
  act(() => root.render(createElement(Inspector, {
    tool: step, diffJump, open, showReadRequests, todos: [], warnings: [], diagnostics: {},
    textActions: { scope, workspace: '/project', current: owner => available && step === owner,
      keymap: effectiveKeymap({}, false), find: { current: null } },
  })));
}

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  available = true;
  tool = {
    callId: 'edit', messageId: MESSAGE_ID, resultId: MESSAGE_ID_2, changeChecked: true, name: 'apply_patch',
    arguments: { path: 'wrong.rs' }, argumentsText: 'wrong.rs', status: 'completed', isError: false, output: 'ok',
    diff, images: [], seq: 1, truncated: false, durationMs: null, startedAt: null, finishedAt: null, progress: '',
  };
  host = document.createElement('div');
  anchor = document.createElement('button');
  document.body.append(host, anchor);
  root = createRoot(host);
  anchor.focus();
  document.documentElement.style.setProperty('--ui-zoom', '1.2');
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function(this: HTMLElement) {
    const panel = this.closest('[data-dock-panel]')!;
    if (this === panel) return new DOMRect(0, 48, 300, 360);
    if (this.hasAttribute('data-inspector-files')) return new DOMRect(0, 48, 300, 36);
    const i = this.dataset.inspectorFile ?? this.querySelector<HTMLElement>('[data-inspector-file]')?.dataset.inspectorFile;
    if (i === undefined) return new DOMRect(0, 0, 0, 0);
    return new DOMRect(0, (160 + Number(i) * 360 - panel.scrollTop) * 1.2, 300,
      this.classList.contains('diff-file') ? 432 : 48);
  });
});
afterEach(() => {
  act(() => root.unmount());
  anchor.remove();
  host.remove();
  document.getSelection()?.removeAllRanges();
  document.documentElement.style.removeProperty('--ui-zoom');
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it('withdraws patch subtitles on owner or receipt loss instead of reusing suggested argument paths', () => {
  const summary = () => get('.inspector-target');
  const step = { ...tool, arguments: { patch: diff.replace('read me.md', 'other.rs') } };
  render(undefined, step, 'primary', true, true);
  expect(summary().textContent).toBe('read me.md +2 more · 3 updated');
  expect(summary().title).toBe(summary().textContent);
  render(undefined, step, 'child');
  expect(summary().textContent).toBe('patch');
  render(undefined, { ...step, diff: null }, 'primary', true, true);
  expect(summary().textContent).toBe('patch');
  expect(document.activeElement).toBe(anchor);
});

it('reveals the exact heading on a cold open and forces Diff again for the same operation without replaying a consumed jump', () => {
  const last = jump(2);
  render(last);
  expect(document.activeElement).toBe(heading(2));
  expect(title()).toBe(paths[2]);
  expect(heading(2).getAttribute('aria-current')).toBe('true');
  expect(heading(2).getBoundingClientRect().top).toBeCloseTo(88);
  expect(host.scrollTop).toBe(0);
  const output = get('.inspector-tabs button:nth-child(2)');
  click(output);
  render(last);
  expect(output.getAttribute('aria-pressed')).toBe('true');
  expect(nav()).toBeNull();
  anchor.focus();
  render(jump(1));
  expect(get('.inspector-tabs button:first-child').getAttribute('aria-pressed')).toBe('true');
  expect(document.activeElement).toBe(heading(1));
  expect(title()).toBe(paths[1]);
  expect(heading(1).getBoundingClientRect().top).toBeCloseTo(88);
});

it('wraps within the patch, leaves code and native selection intact, and keeps focus on the activated button', () => {
  render(jump(2));
  const first = get('.diff-text');
  const controls = nav().querySelectorAll('button');
  expect(controls).toHaveLength(2);
  expect(press(']')).toBe(true);
  expect(document.activeElement).toBe(heading(0));
  expect(title()).toBe(paths[0]);
  expect(heading(2).hasAttribute('aria-current')).toBe(false);
  expect(controls[0].getAttribute('aria-description')).toBe(paths[2]);
  for (const mod of [{ altKey: true }, { shiftKey: true }, { ctrlKey: true }, { metaKey: true },
    { isComposing: true }, { keyCode: 229 }]) expect(press('[', mod)).toBe(false);
  const selection = document.getSelection()!;
  selection.selectAllChildren(first);
  expect(press(']')).toBe(false);
  expect(selection.toString()).toBe('before');
  selection.removeAllRanges();
  click(controls[0]);
  expect(document.activeElement).toBe(controls[0]);
  expect(title()).toBe(paths[2]);
  click(controls[1]);
  expect(document.activeElement).toBe(controls[1]);
  expect(title()).toBe(paths[0]);
  expect(get('.diff-text')).toBe(first);
  expect(host.querySelectorAll('.diff-file')).toHaveLength(3);
  expect(nav().textContent).not.toContain('wrong.rs');
});

it('follows manual dock scrolling without stealing focus or disturbing the rest of the workbench', () => {
  render(jump(0));
  const before = document.activeElement;
  const dock = panel();
  dock.scrollTop += 720;
  const offset = dock.scrollTop;
  act(() => { dock.dispatchEvent(new Event('scroll')); });
  expect(title()).toBe(paths[2]);
  expect(dock.scrollTop).toBe(offset);
  expect(document.activeElement).toBe(before);
});

it('never retargets an old choice after a new chat, reused ID, replaced patch, cancelled call or close', () => {
  const choice = jump(2);
  render(choice, { ...tool });
  expect(document.activeElement).toBe(anchor);
  render(choice, tool, 'other');
  render(choice);
  expect(document.activeElement).toBe(anchor);
  render(jump(1), { ...tool, diff: diff.replace('导航', 'rewritten') });
  expect(document.activeElement).toBe(anchor);
  render(jump(1), { ...tool, status: 'cancelled', isError: true });
  expect(nav()).toBeNull();
  const retired = jump(2);
  render(retired, tool, 'primary', false);
  render(retired);
  expect(document.activeElement).toBe(anchor);
});

it('respects interruptions, detached origins and later user focus even when the owner becomes active again', () => {
  const choice = jump(1);
  available = false;
  render(choice);
  available = true;
  render(choice);
  expect(document.activeElement).toBe(anchor);
  const action = nav().querySelector('button')!;
  available = false;
  click(action);
  expect(title()).toBe(paths[0]);
  available = true;
  render(jump(1));
  expect(document.activeElement).toBe(action);
  anchor.focus();
  const modal = document.createElement('div');
  modal.setAttribute('aria-modal', 'true');
  document.body.append(modal);
  const held = jump(1);
  render(held);
  modal.remove();
  render(held);
  expect(document.activeElement).toBe(anchor);
  anchor.remove();
  render(jump(2));
  expect(document.activeElement).toBe(document.body);
});
