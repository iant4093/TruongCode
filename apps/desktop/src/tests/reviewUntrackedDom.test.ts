// @vitest-environment jsdom
import { act, createElement, StrictMode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { ReviewPanel, type ReviewPanelProps } from '../components/ReviewPanel';
import { reviewUntrackedFolder, type SessionReview } from '../contract';
import { exactUntracked, untrackedChoices, untrackedPath } from '../lib/reviewUntracked';
import { resolveReviewQuoteSelection } from '../lib/messageQuotesDom';
import { setFieldValue } from '../lib/fieldEdit';

const invoke = vi.hoisted(() => vi.fn<(name: string, args: Record<string, unknown>) => Promise<unknown>>());
vi.mock('@tauri-apps/api/core', async load => ({ ...await load<typeof import('@tauri-apps/api/core')>(), invoke }));
const session = '10000000-1000-4000-8000-100000000001';
const ticket = '20000000-1000-4000-8000-100000000002';
const workspace = '/work/repo';
const folder = 'z box[1]/資料';
const cmd = 'review_untracked_folder';

function reply(path: string): SessionReview {
  const files = ['a.txt', 'b.txt'].map(name => ({
    path: path + '/' + name, status: 'added' as const, additions: 1, deletions: 0, binary: false, truncated: false,
    diff: ['--- /dev/null', '+++ b/' + path + '/' + name, '@@ -0,0 +1 @@', '+content of ' + name, ''].join('\n'),
  }));
  return { source: 'uncommitted', session_id: session, baseline: null, files, is_git: true, ignore_whitespace: false,
    totals: { files: 2, additions: 2, deletions: 0, truncated: true } };
}
let container: HTMLDivElement;
let root: Root;
let props: ReviewPanelProps;
let response: (name: string) => Promise<SessionReview>;
const reads = () => invoke.mock.calls.filter(([name]) => name === cmd);
const global = () => invoke.mock.calls.filter(([name]) => name === 'review_changes');
const button = (text: string) => Array.from(container.querySelectorAll('button')).find(b => b.textContent === text)!;
const input = () => container.querySelector<HTMLInputElement>('[aria-label="Workspace folder"]')!;
const pane = () => container.querySelector<HTMLElement>('.review-untracked .review-diff-pane')!;
const click = async (target: HTMLElement) => { await act(async () => { target.click(); }); };
const key = async (target: HTMLElement, key: string, args: KeyboardEventInit = {}) => {
  const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key, ...args });
  await act(async () => { target.dispatchEvent(event); });
  return event.defaultPrevented;
};
const render = async (change: Partial<ReviewPanelProps> = {}) => {
  props = { ...props, ...change };
  await act(async () => root.render(createElement(StrictMode, null, createElement(ReviewPanel, props))));
};
async function choose() {
  await render();
  await click(container.querySelector('[data-review-source="uncommitted"]')!);
  await click(button('Untracked folder'));
  const select = container.querySelector<HTMLSelectElement>('[aria-label="Folders in loaded changes"]')!;
  act(() => {
    select.value = folder;
    select.dispatchEvent(new Event('change', { bubbles: true }));
  });
  expect(input().value).toBe(folder);
  expect(document.activeElement).toBe(input());
}

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  response = async path => reply(path);
  invoke.mockReset().mockImplementation(async (name, args) => {
    if (name === cmd) return response(String(args.folder));
    if (name !== 'review_changes') throw Error('Unexpected request ' + name);
    return { ...reply(folder), source: args.source, session_id: args.sessionId, review_ticket: ticket };
  });
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
  props = { sessionId: session, workspacePath: workspace, open: true, onClose: vi.fn(), onQuote: vi.fn(),
    reviewWatch: { current: null }, refreshKey: 0 };
});
afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.unstubAllGlobals();
  localStorage.clear();
  expect(invoke.mock.calls.every(([name]) => [cmd, 'review_changes'].includes(name))).toBe(true);
  expect(props.onQuote).not.toHaveBeenCalled();
});

it('uses only explicit selection, reviews visible file contents and returns to the broad source deliberately', async () => {
  await choose();
  const count = global().length;
  await key(input(), 'Enter', { repeat: true });
  await key(input(), 'Enter', { isComposing: true });
  await key(input(), 'Enter', { ctrlKey: true });
  expect(reads()).toEqual([]);
  expect(await key(input(), 'Enter')).toBe(true);
  expect(reads()).toEqual([[cmd, { expectedWorkspace: workspace, sessionId: session, folder }]]);
  expect(global().length).toBe(count);
  expect(container.textContent).toContain('Partial review');
  expect(container.querySelector('[data-review-source], [data-review-path], .review-line-comment-button, [data-testid="review-export-patch"]')).toBeNull();
  expect(document.activeElement).toBe(button('Back to Uncommitted'));
  const selection = document.getSelection()!;
  selection.selectAllChildren(pane().querySelector('.diff-text')!);
  expect(resolveReviewQuoteSelection(selection)).toBeNull();
  expect(await key(pane(), ']')).toBe(false);
  selection.removeAllRanges();
  pane().focus();
  expect(await key(pane(), ']')).toBe(true);
  expect(pane().textContent).toContain('content of b.txt');
  expect(await key(pane(), 'ArrowLeft')).toBe(true);
  expect(pane().textContent).toContain('content of a.txt');
  await click(button('Back to Uncommitted'));
  expect(global().length).toBe(count + 1);
  expect(global().at(-1)?.[1].source).toBe('uncommitted');
  expect(pane()).toBeNull();
});

it('leaves an open line comment and selection intact when folder lookup is unavailable', async () => {
  await choose();
  await click(container.querySelector('[data-review-comment-button="new:1"]')!);
  const comment = container.querySelector<HTMLTextAreaElement>('[data-review-comment-input]')!;
  act(() => setFieldValue(comment, 'unfinished note', 4));
  expect(button('Untracked folder').disabled).toBe(true);
  expect(button('Review folder').disabled).toBe(true);
  await click(button('Review folder'));
  expect(reads()).toHaveLength(0);
  expect(comment.value).toBe('unfinished note');
  expect(comment.selectionStart).toBe(4);
  expect(document.activeElement).toBe(comment);
});

it('keeps the demo free of native actions and never widens a read after bridge loss', async () => {
  await choose();
  await click(button('Review folder'));
  const count = global().length;
  vi.unstubAllGlobals();
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  await render();
  expect(pane()).toBeNull();
  expect(global().length).toBe(count);
  expect(reads()).toHaveLength(1);
  await render({ open: false });
  await render({ open: true });
  await click(container.querySelector('[data-review-source="uncommitted"]')!);
  expect(button('Untracked folder')).toBeUndefined();
  expect(reads()).toHaveLength(1);
});

it.each(['refresh', 'watch', 'workspace', 'closed', 'session', 'back'])('retires pending content on %s', async how => {
  let finish!: (r: SessionReview) => void;
  response = () => new Promise(resolve => { finish = resolve; });
  await choose();
  const count = global().length;
  await click(button('Review folder'));
  expect(container.textContent).toContain('Reading untracked');
  if (how === 'watch') {
    act(() => props.reviewWatch?.current?.record({ paths: [{ path: folder + '/a.txt', kind: 'changed' }], truncated: false }));
  } else if (how === 'back') await click(button('Back to Uncommitted'));
  else if (how === 'workspace') await render({ workspacePath: '/other' });
  else if (how === 'session') await render({ sessionId: null });
  else if (how === 'closed') await render({ open: false });
  else await render({ refreshKey: 1 });
  const clipped = reply(folder);
  clipped.files[0]!.diff += '+retired-marker\n';
  await act(async () => finish(clipped));
  expect(container.textContent).not.toContain('retired-marker');
  if (how === 'refresh' || how === 'watch') {
    expect(container.textContent).toContain('out of date');
    expect(global().length).toBe(count);
    expect(reads()).toHaveLength(1);
    response = async path => reply(path);
    await click(button('Refresh'));
    expect(pane().textContent).toContain('content of a.txt');
    expect(reads()).toHaveLength(2);
  }
});

it('never widens a rejected lookup or displays raw diagnostics and ignores a prior deferred failure', async () => {
  await choose();
  let fail!: () => void;
  response = () => new Promise((_, reject) => { fail = () => reject(Error('private-marker')); });
  const before = global().length;
  await click(button('Review folder'));
  response = async path => reply(path);
  await click(button('Change folder'));
  await click(button('Review folder'));
  await act(async () => fail());
  expect(pane().textContent).toContain('content of a.txt');
  response = async () => { throw Error('private-marker'); };
  await click(button('Refresh'));
  expect(container.querySelector('[role="alert"]')?.textContent).toContain('unavailable');
  expect(container.textContent).not.toContain('private-marker');
  expect(pane()).toBeNull();
  expect(global().length).toBe(before);
});

it('rejects unsafe names, partial ownership and ambiguous replies without a file or model request', async () => {
  for (const name of ['', '/outside', '..', '../folder', 'a//b', 'a\\b', 'a/.git', 'C:folder', 'Z:/file', 'a:b',
    'AUX', 'prn.txt', 'sub/COM1', 'space ', 'x\n', '?', 'foo*', '\u202e', 'ø'.repeat(700)]) {
    expect(untrackedPath(name), name).toBe(false);
    await expect(reviewUntrackedFolder(workspace, session, name)).rejects.toThrow();
  }
  expect(reads()).toHaveLength(0);
  const valid = reply(folder);
  expect(untrackedChoices(valid.files)).toEqual(['z box[1]', folder]);
  expect(exactUntracked(valid, session, folder)).toBe(true);
  for (const next of [
    { ...valid, session_id: 'foreign' }, { ...valid, review_ticket: ticket }, reply(folder + '-second'),
    { ...valid, files: [valid.files[0]!, valid.files[0]!] },
    { ...valid, files: valid.files.map(f => ({ ...f, diff: 'x'.repeat(65537) })) },
    { ...valid, files: valid.files.map(f => ({ ...f, old_path: 'foreign' })) },
    { ...valid, files: valid.files.map(f => ({ ...f, path: folder + '/../foreign' })) },
    { ...valid, files: valid.files.map(f => ({ ...f, status: 'modified' as const })) },
  ]) expect(exactUntracked(next, session, folder)).toBe(false);
});
