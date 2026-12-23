// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import { Inspector } from '../components/Inspector';
import type { ToolStepView } from '../lib/ledger';
import { effectiveKeymap } from '../lib/keymap';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import { indexInspector } from '../lib/inspectorText';
import { assistantMessage, MESSAGE_ID, MESSAGE_ID_2, snapshot, toolCallPart, toolMessage,
  toolResultPart, userMessage } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => undefined }));

const output = 'One\n' + 'middle\n'.repeat(138) + '🙂Cafe\u0301 Straße\nCAFÉ\n';
const tool: ToolStepView = {
  callId: 'a', messageId: MESSAGE_ID, resultId: MESSAGE_ID_2, name: 'bash', status: 'error', isError: true,
  arguments: { command: 'cargo test' }, argumentsText: '{"command":"cargo test"}', progress: '',
  output, images: [], diff: null, seq: 0, truncated: false, startedAt: 2, finishedAt: 3, durationMs: 1,
};
const writeText = vi.fn();
const original = Object.getOwnPropertyDescriptor(navigator, 'clipboard');
const scroll = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'scrollIntoView');
let root: Root;
let host: HTMLElement;
let current: boolean;
const get = (css: string) => host.querySelector<HTMLElement>(css);
const field = () => get('.inspector-find-bar input') as HTMLInputElement | null;
const status = () => get('.inspector-find-bar .find-status')?.textContent;
const copy = () => get('[aria-label="Copy tool output"]');
const trigger = () => get('.inspector-text-actions [aria-expanded]')!;
const click = (node: HTMLElement) => act(() => { node.focus(); node.click(); });
const query = (value: string) => act(() => {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field(), value);
  field()!.dispatchEvent(new Event('input', { bubbles: true }));
});
function press(node: HTMLElement, key: string, init: KeyboardEventInit = {}) {
  const event = new KeyboardEvent('keydown', { key, cancelable: true, bubbles: true, ...init });
  act(() => { node.focus(); node.dispatchEvent(event); });
  return event.defaultPrevented;
}

function render(step = tool, scope = 'one', open = true) {
  act(() => root.render(createElement(Inspector, {
    tool: step, open, todos: [], diagnostics: {}, warnings: [],
    textActions: { scope, workspace: '/work', current: () => current,
      keymap: effectiveKeymap({}, false), find: { current: null } },
  })));
}

beforeEach(() => {
  localStorage.clear();
  current = true;
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  vi.stubGlobal('requestAnimationFrame', (run: FrameRequestCallback) => { queueMicrotask(() => run(1)); return 1; });
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Object.defineProperty(HTMLElement.prototype, 'scrollIntoView', { configurable: true, value: vi.fn() });
  Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText } });
  writeText.mockReset().mockResolvedValue(undefined);
  invoke.mockReset();
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  if (original) Object.defineProperty(navigator, 'clipboard', original);
  else Reflect.deleteProperty(navigator, 'clipboard');
  if (scroll) Object.defineProperty(HTMLElement.prototype, 'scrollIntoView', scroll);
  else Reflect.deleteProperty(HTMLElement.prototype, 'scrollIntoView');
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  localStorage.clear();
});

it('routes a custom shortcut to the selected output and preserves regular session Find elsewhere', async () => {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ keymapOverrides: { findInSession: ['F2'] } }));
  invoke.mockImplementation(async (command: string) => {
    switch (command) {
      case 'bootstrap': return snapshot({ messages: [
        userMessage('aaaaaaaa-9999-4999-9999-111111111111', 'test'),
        assistantMessage(MESSAGE_ID, [toolCallPart('a', 'bash', tool.arguments)]),
        toolMessage(MESSAGE_ID_2, [toolResultPart('a', 'bash', output, true)]),
      ] });
      case 'get_home_overview': return { workspace_path: '/work/demo', projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_worktrees': return { worktrees: [], branches: [] };
      case 'read_goal': return null;
      case 'list_projects': case 'list_empty_sessions': case 'pending_questions': case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected ' + command);
    }
  });
  await act(async () => { root.render(createElement(App)); });
  await act(async () => { get('.tool-step-main')!.click(); });
  await act(async () => { await vi.dynamicImportSettled(); });
  // Startup reads the active session's goal. Neither kind of Find should
  // make any native requests of its own after the Inspector opens.
  const beforeFind = invoke.mock.calls.slice();
  const tab = get('#dock-tab-inspector')!;
  expect(trigger().getAttribute('aria-keyshortcuts')).toBe('F2');
  press(tab, 'f', { ctrlKey: true });
  expect(field()).toBeNull();
  expect(press(tab, 'F2')).toBe(true);
  expect(document.activeElement).toBe(field());
  query('cafe');
  expect(status()).toBe('1 of 2');
  expect(get('.find-bar[aria-label="Find in session"]')).toBeNull();
  expect(press(tab, 'g', { ctrlKey: true })).toBe(true);
  expect(status()).toBe('2 of 2');
  expect(press(tab, 'g', { ctrlKey: true, shiftKey: true })).toBe(true);
  expect(status()).toBe('1 of 2');
  expect(press(field()!, 'F2')).toBe(true);
  expect(field()!.selectionEnd).toBe(4);
  expect(press(field()!, 'Escape')).toBe(true);
  expect(field()).toBeNull();
  expect(document.activeElement).toBe(tab);
  expect(press(get('textarea.composer-input')!, 'F2')).toBe(true);
  expect(get('.find-bar[aria-label="Find in session"]')).not.toBeNull();
  expect(field()).toBeNull();
  expect(writeText).not.toHaveBeenCalled();
  expect(invoke.mock.calls).toEqual(beforeFind);
  expect(invoke.mock.calls.map(([name]) => name).filter(name => /read_workspace|terminal_|send_prompt/.test(name))).toEqual([]);
});

it('wraps visible matches, preserves IME, and never indexes arguments or images', () => {
  render({ ...tool, truncated: true });
  expect(copy()).toBeNull();
  click(trigger());
  query('cargo');
  expect(status()).toBe('No matches');
  query('cafe');
  expect(status()).toBe('1 of 2');
  expect(press(field()!, 'Enter', { isComposing: true })).toBe(false);
  expect(status()).toBe('1 of 2');
  expect(press(field()!, 'Escape', { keyCode: 229 })).toBe(false);
  expect(press(field()!, 'Enter')).toBe(true);
  expect(status()).toBe('2 of 2');
  press(field()!, 'F3');
  expect(status()).toBe('1 of 2');
  press(field()!, 'g', { ctrlKey: true, shiftKey: true });
  expect(status()).toBe('2 of 2');
  query('STRASSE');
  expect(status()).toBe('1 of 1');
  click(get('.inspector-tabs .button:last-child')!);
  expect(get('.inspector-code')!.textContent).toBe(tool.argumentsText);
  expect(field()).toBeNull();
  expect(trigger()).toBeNull();
  expect(copy()).toBeNull();
});

it('searches displayed diff lines only and preserves original grapheme offsets without replacing nodes', () => {
  render({ ...tool, diff: '--- a/label\n+++ b/label\n@@ -1 +1 @@\n-🙂Cafe\u0301\n+Straße\n' });
  const root = get('.inspector-tool > .inspector-panel')!;
  const data = indexInspector(root, { pane: 'diff', text: '', copy: false })!;
  expect(data.search('label').count).toBe(0);
  expect(data.search('1').count).toBe(0);
  expect(data.search('cafe').range(0)?.toString()).toBe('Cafe\u0301');
  const hit = data.search('STRASSE');
  expect(hit.range(0)?.toString()).toBe('Straße');
  click(trigger());
  query('cafe');
  expect(status()).toBe('1 of 1');
  expect(copy()).toBeNull();
  const text = get('.diff-line-add .diff-text')!;
  expect(hit.range(0)?.startContainer).toBe(text.firstChild);
  text.textContent = 'changed';
  expect(hit.range(0)).toBeUndefined();
});

it('allows one explicit write, drops the reply after replacement, and never retries a denial', async () => {
  let settle!: () => void;
  writeText.mockImplementationOnce(() => new Promise<void>(resolve => { settle = resolve; }));
  render();
  click(trigger());
  query('cafe');
  const prior = copy()!;
  click(prior);
  click(prior);
  expect(writeText.mock.calls).toEqual([[output]]);
  render({ ...tool, output: 'different' });
  expect(field()).toBeNull();
  expect(prior.isConnected).toBe(false);
  await act(async () => { settle(); });
  expect(get('.inspector-copy-status')).toBeNull();
  writeText.mockRejectedValueOnce(new Error('private error'));
  await act(async () => { copy()!.click(); });
  expect(get('.inspector-copy-status')?.textContent).toContain('Copy failed');
  expect(host.textContent).not.toContain('private error');
  expect(writeText.mock.calls).toEqual([[output], ['different']]);
  expect(host.querySelector('textarea')).toBeNull();
});

it('requires a fresh visible source in the original chat even for repeated call IDs', async () => {
  render();
  click(trigger());
  query('middle');
  const old = copy()!;
  render(tool, 'two');
  expect(field()).toBeNull();
  expect(old.isConnected).toBe(false);
  old.click();
  current = false;
  click(copy()!);
  click(trigger());
  expect(field()).toBeNull();
  current = true;
  const source = get('[data-inspector-output]')!;
  source.hidden = true;
  click(copy()!);
  source.hidden = false;
  source.style.visibility = 'hidden';
  click(copy()!);
  source.style.visibility = '';
  copy()!.hidden = true;
  click(copy()!);
  copy()!.hidden = false;
  vi.mocked(document.hasFocus).mockReturnValue(false);
  click(copy()!);
  vi.mocked(document.hasFocus).mockReturnValue(true);
  source.textContent = 'replacement';
  click(copy()!);
  expect(writeText).not.toHaveBeenCalled();
  source.textContent = output;
  await act(async () => { copy()!.click(); });
  expect(writeText.mock.calls).toEqual([[output]]);
  expect(get('.inspector-copy-status')?.textContent).toBe('Output copied.');
  render(tool, 'two', false);
  expect(copy()).toBeNull();
  expect(trigger()).toBeNull();
  expect(get('.inspector-copy-status')).toBeNull();
});

it('bounds huge imported output and uses packed offsets even with a match on every character', () => {
  const text = 'x'.repeat(512 * 1024);
  render({ ...tool, output: text });
  click(trigger());
  query('x');
  expect(status()).toBe('1 of 524288');
  press(field()!, 'Enter', { shiftKey: true });
  expect(status()).toBe('524288 of 524288');
  expect(copy()).toBeNull();
  render({ ...tool, output: text + 'x' });
  expect(field()).toBeNull();
  click(trigger());
  query('x');
  expect(status()).toBe('Too large to search');
  const partial = document.createElement('div');
  host.append(partial);
  for (const part of ['before', text, 'unexpected']) {
    const line = document.createElement('span');
    line.className = 'diff-text';
    line.textContent = part;
    partial.append(line);
  }
  const index = indexInspector(partial, { pane: 'diff', text, copy: false });
  expect(index?.partial).toBe(true);
  expect(index?.search('before').count).toBe(1);
  expect(index?.search('unexpected').count).toBe(0);
});
