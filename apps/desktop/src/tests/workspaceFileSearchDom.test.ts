// @vitest-environment jsdom
import { act, createElement, createRef, Fragment, StrictMode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { CommandPalette } from '../components/CommandPalette';
import { FileTreeFilter } from '../components/FileTreeFilter';
import { QuickOpen } from '../components/QuickOpen';
import { searchWorkspaceFiles, type FileSearchRequest, type WorkspaceFileMatch } from '../contract';
import { PALETTE_FILE_LIMIT } from '../lib/palette';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));

const search = 'search_workspace_files';
const cancel = 'cancel_workspace_file_search';
const project = 'C:\\Work\\工具';
const uuid = /^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/;
const row = (name: string) => ({ path: name, name, dir: '' });
type Args = { query: string; limit: number; expectedWorkspace: string; request: FileSearchRequest };
type Task = { args: Args; done: (files: WorkspaceFileMatch[]) => void; reject: (reason: string) => void };
const tasks: Task[] = [];
const unexpected = vi.fn();
const inputRef = createRef<HTMLInputElement>();
const scroll = Element.prototype.scrollIntoView;
let root: Root;
let host: HTMLDivElement;
const calls = (command: string) => invoke.mock.calls.filter(([name]) => name === command).map(([, args]) => args);
const advance = (time = 160) => act(async () => { await vi.advanceTimersByTimeAsync(time); });
const type = (selector: string, text: string) => act(async () => {
  const input = host.querySelector<HTMLInputElement>(selector)!;
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, text);
  input.dispatchEvent(new Event('input', { bubbles: true }));
});

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  Element.prototype.scrollIntoView = vi.fn();
  tasks.length = 0;
  unexpected.mockReset();
  invoke.mockReset().mockImplementation((command: string, args: Args) => {
    if (command === cancel) return Promise.resolve();
    if (command !== search) throw new Error('Unexpected command');
    return new Promise<WorkspaceFileMatch[]>((done, reject) => tasks.push({ args, done, reject }));
  });
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  Element.prototype.scrollIntoView = scroll;
  vi.useRealTimers();
  vi.unstubAllGlobals();
  expect(unexpected).not.toHaveBeenCalled();
  expect(invoke.mock.calls.map(([name]) => name).filter(name => name !== cancel && name !== search)).toEqual([]);
});

function render({ workspace = project, tree = 'tree', quick = true, palette = true,
  open = true, watchTick = 0, lookup = undefined as undefined | ((q: string, limit: number) => Promise<WorkspaceFileMatch[]>),
} = {}) {
  return act(async () => root.render(createElement(StrictMode, null, createElement(Fragment, null,
    quick && createElement(QuickOpen, {
      tabs: { workspace, root: 'chat', paths: [], active: null, closed: [] },
      onChoose: unexpected, onDismiss: unexpected, editors: [], revealLabel: 'Reveal',
      onReveal: unexpected, onOpenInEditor: unexpected, watchTick,
    }),
    createElement(FileTreeFilter, {
      workspace, inputRef, open, watchTick, refreshTick: 0, activePath: null, value: tree, onChange: unexpected,
      onRefresh: unexpected, onOpenFile: unexpected, onMenu: unexpected,
    }),
    palette && createElement(CommandPalette, {
      workspacePath: workspace, commands: [], sessions: [], watchTick, onDismiss: unexpected,
      onCommand: unexpected, onOpenSession: unexpected, onOpenFile: unexpected, searchFiles: lookup,
    }),
  ))));
}

const paletteInput = '.palette-search-input:not(.quick-open-input)';
const quickInput = '.quick-open-input';
function request(index: number, query: string, sequence: number, expectedWorkspace = project, limit = 50) {
  const args = tasks[index].args;
  expect(args).toEqual({ query, limit, expectedWorkspace, request: { consumer: expect.stringMatching(uuid), sequence } });
  return args.request;
}

it('keeps preview on the current result and rejects an old press across a file search refresh', async () => {
  const preview = vi.fn();
  let current = true;
  const display = (watchTick: number) => act(async () => root.render(createElement(FileTreeFilter, {
    workspace: project, inputRef, open: true, watchTick, refreshTick: 0, activePath: null,
    value: 'tree', onChange: unexpected, onRefresh: unexpected, onOpenFile: unexpected, onMenu: unexpected,
    current: () => current, onPreview: preview,
  })));
  const reply = [row('tree.ts'), row('tree.txt'), row('tree.png')];
  const trigger = (init: KeyboardEventInit = {}) => act(() => {
    inputRef.current!.dispatchEvent(new KeyboardEvent('keydown', {
      key: 'Enter', bubbles: true, cancelable: true, altKey: true, ...init,
    }));
  });
  await display(0);
  await advance();
  await act(async () => tasks[0].done(reply));
  const field = inputRef.current!;
  act(() => field.focus());
  for (const init of [{ repeat: true }, { shiftKey: true }, { metaKey: true }, { ctrlKey: true },
    { isComposing: true }, { keyCode: 229 }]) trigger(init);
  current = false;
  trigger();
  current = true;
  field.blur();
  trigger();
  act(() => field.focus());
  const eye = () => host.querySelector<HTMLElement>('[data-filter-path="tree.ts"] [data-files-preview]')!;
  expect(host.querySelectorAll('[data-files-preview]')).toHaveLength(2);
  act(() => { eye().dispatchEvent(new MouseEvent('pointerdown', { bubbles: true })); });
  await display(1);
  trigger();
  expect(host.querySelector('[data-files-preview]')).toBeNull();
  await advance();
  await act(async () => tasks[1].done(reply));
  act(() => { eye().dispatchEvent(new MouseEvent('click', { detail: 1, bubbles: true })); });
  expect(preview).not.toHaveBeenCalled();
  trigger();
  expect(preview).toHaveBeenCalledExactlyOnceWith('tree.ts');
  await display(2);
  await advance();
  await act(async () => tasks[2].done([row('tree.png')]));
  expect(field.hasAttribute('aria-activedescendant')).toBe(false);
  trigger();
  expect(preview).toHaveBeenCalledTimes(1);
});

it('scopes all three native consumers independently, advances only at dispatch and cancels only pending work', async () => {
  await render();
  await type(paletteInput, 'source');
  await advance();
  expect(calls(search)).toHaveLength(3);
  const a = request(0, '', 1);
  const b = request(1, 'tree', 1);
  const c = request(2, 'source', 1, project, PALETTE_FILE_LIMIT);
  expect(new Set([a.consumer, b.consumer, c.consumer]).size).toBe(3);
  await type(quickInput, 'intermediate');
  await type(quickInput, 'next');
  expect(calls(cancel)).toEqual([{ request: a }]);
  await act(async () => tasks[1].done([row('tree.ts')]));
  await render({ tree: 'filter' });
  expect(calls(cancel)).toEqual([{ request: a }]);
  await type(paletteInput, '');
  expect(calls(cancel)).toEqual([{ request: a }, { request: c }]);
  await advance(119);
  expect(tasks).toHaveLength(3);
  await advance(1);
  const next = request(3, 'next', 2);
  const filter = request(4, 'filter', 2);
  expect(next.consumer).toBe(a.consumer);
  expect(filter.consumer).toBe(b.consumer);
  await act(async () => {
    tasks[0].done([row('stale.ts')]);
    tasks[2].reject('Stale failure');
    tasks[3].done([row('visible.ts')]);
  });
  expect(host.textContent).not.toContain('stale.ts');
  expect(host.textContent).not.toContain('Stale failure');
  expect(host.querySelector('.quick-open-row')?.textContent).toContain('visible.ts');
  await render({ tree: 'filter', open: false });
  expect(calls(cancel)).toEqual([{ request: a }, { request: c }, { request: filter }]);
  await act(async () => root.render(null));
  expect(calls(cancel)).toHaveLength(3);
  await act(async () => tasks[4].reject('After unmount'));
  expect(tasks).toHaveLength(5);
});

it('clears prior workspace results, ignores delayed replies and never retries a scoped command unbound', async () => {
  await render({ palette: false });
  await advance();
  const first = request(0, '', 1);
  await act(async () => tasks[1].done([row('sensitive.ts')]));
  expect(host.textContent).toContain('sensitive.ts');
  await render({ workspace: '/another', palette: false });
  expect(host.textContent).not.toContain('sensitive.ts');
  expect(calls(cancel)).toEqual([{ request: first }]);
  await advance();
  const second = request(2, '', 2, '/another');
  const filter = request(3, 'tree', 2, '/another');
  expect(second.consumer).toBe(first.consumer);
  await render({ palette: false });
  await advance();
  expect(calls(cancel)).toEqual([{ request: first }, { request: second }, { request: filter }]);
  expect(request(4, '', 3).consumer).toBe(first.consumer);
  expect(request(5, 'tree', 3).consumer).toBe(filter.consumer);
  await act(async () => {
    tasks[0].done([row('stale.ts')]);
    tasks[2].done([row('outside.ts')]);
    tasks[3].reject('Other project');
    tasks[4].reject('Workspace changed');
    tasks[5].done([row('active.ts')]);
  });
  await advance(1000);
  expect(host.textContent).not.toMatch(/stale\.ts|outside\.ts|Other project/);
  expect(host.textContent).toContain('Workspace changed');
  expect(host.textContent).toContain('active.ts');
  expect(tasks).toHaveLength(6);
  expect(calls(cancel)).toHaveLength(3);
});

it('cancels a palette lookup at watch refresh and close, including WebViews without randomUUID', async () => {
  const fill = vi.fn((bytes: Uint8Array) => bytes.fill(0x42));
  vi.stubGlobal('crypto', { getRandomValues: fill });
  await render({ tree: '', quick: false });
  await type(paletteInput, 'docs');
  await advance();
  const first = request(0, 'docs', 1, project, PALETTE_FILE_LIMIT);
  expect(first.consumer).toBe('42424242-4242-4242-8242-424242424242');
  await render({ tree: '', quick: false, watchTick: 1 });
  await advance();
  const second = request(1, 'docs', 2, project, PALETTE_FILE_LIMIT);
  expect(second.consumer).toBe(first.consumer);
  expect(calls(cancel)).toEqual([{ request: first }]);
  await render({ tree: '', quick: false, palette: false });
  expect(calls(cancel)).toEqual([{ request: first }, { request: second }]);
  await act(async () => {
    tasks[0].reject('Old error');
    tasks[1].done([row('after.ts')]);
  });
  expect(host.textContent).not.toMatch(/Old error|after\.ts/);
  expect(fill).toHaveBeenCalledOnce();
});

it('keeps legacy and explicitly injected searches on the existing two-argument path', async () => {
  const lookup = vi.fn(async () => [row('injected.md')]);
  await render({ workspace: '', tree: 'tree', lookup });
  await type(paletteInput, 'injected');
  await advance();
  expect(lookup).toHaveBeenCalledExactlyOnceWith('injected', PALETTE_FILE_LIMIT);
  expect(invoke).not.toHaveBeenCalled();
  const legacy = searchWorkspaceFiles('legacy', 8);
  expect(invoke).toHaveBeenCalledExactlyOnceWith(search, { query: 'legacy', limit: 8 });
  tasks[0].done([]);
  await expect(legacy).resolves.toEqual([]);
});
