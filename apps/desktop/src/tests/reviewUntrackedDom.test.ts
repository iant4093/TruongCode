// @vitest-environment jsdom
import { act, createElement, StrictMode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { ReviewPanel, type ReviewPanelProps } from '../components/ReviewPanel';
import { ReviewUntrackedFolder } from '../components/ReviewUntrackedFolder';
import { reviewUntrackedFolder, type SessionReview } from '../contract';
import { exactUntracked, untrackedChoices, untrackedPath } from '../lib/reviewUntracked';
import { resolveReviewQuoteSelection } from '../lib/messageQuotesDom';
import { setFieldValue } from '../lib/fieldEdit';
import { effectiveKeymap } from '../lib/keymap';
import { REVIEW_WRAP_KEY } from '../lib/reviewLayout';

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
const find = () => container.querySelector<HTMLInputElement>('.review-untracked .review-find-bar .find-input');
const match = () => pane()?.querySelector<HTMLElement>('[data-review-current]');
const type = (value: string) => act(() => setFieldValue(find()!, value, value.length));
const byLabel = (label: string) => container.querySelector<HTMLButtonElement>('button[aria-label="' + label + '"]')!;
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

it('shares the Review width shortcut and responsive control in an untracked folder', async () => {
  props.keymap = effectiveKeymap({ expandReview: ['F8'] }, false);
  await choose();
  await key(input(), 'Enter');
  const width = container.querySelector<HTMLButtonElement>('.review-untracked .review-expand-action')!;
  expect(width.title).toBe('Expand Review (F8)');
  expect(width.getAttribute('aria-keyshortcuts')).toBe('F8');
  await click(width);
  expect(width.title).toBe('Collapse Review (F8)');
  await render({ keymap: effectiveKeymap({ expandReview: [] }, false) });
  expect(width.isConnected).toBe(true);
  expect(width.getAttribute('aria-keyshortcuts')).toBeNull();
  expect(width.title).toBe('');
  expect(reads()).toHaveLength(1);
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

it('honors wrap settings without moving code during a drag or altering the active folder Find', async () => {
  localStorage.setItem(REVIEW_WRAP_KEY, 'wrap');
  await choose();
  await key(input(), 'Enter');
  const count = global().length;
  const wrap = () => byLabel('Wrap diff lines');
  const content = () => pane().querySelector<HTMLElement>('[data-review-wrap]')!;
  expect(content().dataset.reviewWrap).toBe('true');
  const line = content().querySelector('.diff-text')!;
  const storage = () => {
    localStorage.setItem(REVIEW_WRAP_KEY, 'scroll');
    act(() => { window.dispatchEvent(new StorageEvent('storage', { key: REVIEW_WRAP_KEY })); });
  };
  act(() => { line.dispatchEvent(new MouseEvent('pointerdown', { button: 0, bubbles: true })); });
  storage();
  expect(content().dataset.reviewWrap).toBe('true');
  document.getSelection()?.selectAllChildren(line);
  act(() => { window.dispatchEvent(new Event('pointerup')); });
  expect(document.getSelection()?.toString()).toBe('content of a.txt');
  expect(content().dataset.reviewWrap).toBe('true');
  document.getSelection()?.removeAllRanges();
  act(() => { document.dispatchEvent(new Event('selectionchange')); });
  expect(content().dataset.reviewWrap).toBe('false');
  expect(content().querySelector('.diff-text')).toBe(line);
  await click(byLabel('Find in changes'));
  type('b.txt');
  const hit = match();
  expect(hit?.textContent).toBe('b.txt');
  await click(wrap());
  expect(match()).toBe(hit);
  expect(document.activeElement).toBe(find());
  expect(find()?.value).toBe('b.txt');
  expect(content().dataset.reviewWrap).toBe('true');
  expect(reads()).toHaveLength(1);
  expect(global()).toHaveLength(count);
});

it('keeps hunk steps in the displayed untracked preview and retires them on a file or owner change', async () => {
  response = async path => {
    const review = reply(path);
    review.files[0].diff += '@@ -0,0 +10 @@\n+second\n';
    review.files[0].additions++;
    review.files[0].truncated = true;
    review.totals.additions++;
    return review;
  };
  await choose();
  await key(input(), 'Enter');
  const next = byLabel('Next hunk');
  const body = pane();
  body.focus();
  expect(await key(body, '}', { shiftKey: true })).toBe(true);
  expect(body.querySelector('[data-review-hunk-current]')?.textContent).toContain('+10');
  expect(next.parentElement?.querySelector('[role="status"]')?.getAttribute('aria-label')).toBe('Hunk 2 of 2 in this preview');
  await click(next);
  expect(next.parentElement?.textContent).toBe('1/2');
  expect(await key(body, ']')).toBe(true);
  expect(byLabel('Next hunk')).toBeNull();
  expect(await key(body, '}', { shiftKey: true })).toBe(false);
  await click(next);
  expect(pane().textContent).toContain('content of b.txt');
  expect(await key(body, '[')).toBe(true);
  expect(byLabel('Next hunk')).not.toBeNull();
  await render({ refreshKey: 1 });
  expect(byLabel('Next hunk')).toBeNull();
  expect(reads()).toHaveLength(1);
});

it('preserves a scrolled folder pane and its active Find before cycling untracked files', async () => {
  props.keymap = effectiveKeymap({}, false);
  await choose();
  await key(input(), 'Enter');
  const diff = pane();
  diff.focus();
  expect(diff.getAttribute('aria-keyshortcuts')).toBe('ArrowLeft ArrowRight [ ]');
  diff.scrollLeft = 40;
  expect(await key(diff, 'ArrowLeft')).toBe(false);
  expect(await key(diff, ']', { repeat: true })).toBe(false);
  expect(diff.textContent).toContain('content of a.txt');
  expect(await key(diff, ']')).toBe(true);
  expect(diff.scrollLeft).toBe(0);
  expect(diff.textContent).toContain('content of b.txt');
  expect(await key(diff, 'f', { ctrlKey: true })).toBe(true);
  type('a.txt');
  diff.focus();
  expect(diff.hasAttribute('aria-keyshortcuts')).toBe(false);
  expect(await key(diff, 'ArrowRight')).toBe(false);
  expect(await key(diff, '[')).toBe(false);
  expect(find()?.value).toBe('a.txt');
  expect(match()?.textContent).toBe('a.txt');
  expect(await key(diff, 'Escape')).toBe(true);
  expect(await key(diff, 'ArrowRight')).toBe(true);
  expect(diff.textContent).toContain('content of b.txt');
  expect(reads()).toHaveLength(1);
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

it.each([false, true])('keeps focused Find in the chosen folder even if paths also occur in Uncommitted, Mac=%s', async mac => {
  props.keymap = effectiveKeymap({}, mac);
  const mod = mac ? { metaKey: true } : { ctrlKey: true };
  await choose();
  const count = global().length;
  await key(input(), 'Enter');
  pane().focus();
  expect(await key(pane(), 'f', { ...mod, isComposing: true })).toBe(false);
  expect(find()).toBeNull();
  expect(await key(pane(), 'f', mod)).toBe(true);
  expect(document.activeElement).toBe(find());
  type(folder);
  expect(container.querySelector('.find-status')?.textContent).toContain('No matches');
  type('CONTENT');
  const status = () => container.querySelector('.find-status')!.textContent;
  expect(status()).toContain('1 of 2');
  expect(status()).toContain('partial');
  expect(match()?.textContent).toBe('content');
  expect(match()?.closest('.diff-text')?.textContent).toBe('content of a.txt');
  expect(await key(find()!, 'Enter')).toBe(true);
  expect(match()?.closest('.diff-text')?.textContent).toBe('content of b.txt');
  expect(document.activeElement).toBe(find());
  expect(await key(find()!, 'g', { ...mod, shiftKey: true })).toBe(true);
  expect(status()).toContain('1 of 2');
  await click(byLabel('Next match'));
  const selection = document.getSelection()!;
  selection.selectAllChildren(match()!.closest('.diff-text')!);
  expect(selection.toString()).toBe('content of b.txt');
  expect(resolveReviewQuoteSelection(selection)).toBeNull();
  selection.removeAllRanges();
  expect(await key(find()!, 'Escape', { repeat: true })).toBe(true);
  expect(find()).not.toBeNull();
  expect(await key(find()!, 'Escape')).toBe(true);
  expect(find()).toBeNull();
  expect(document.activeElement).toBe(pane());
  expect(pane().textContent).toContain('content of b.txt');
  expect(match()).toBeNull();
  expect(global()).toHaveLength(count);
  expect(reads()).toHaveLength(1);
  expect(await key(pane(), 'Escape')).toBe(true);
  expect(global()).toHaveLength(count + 1);
  // The dock returns to the broad source tab while its folder chooser reloads.
  expect(document.activeElement).toBe(container.querySelector('[data-review-source="uncommitted"][aria-pressed="true"]'));
  expect(button('Untracked folder').disabled).toBe(false);
  expect(container.querySelector('.review-find-bar, [data-review-current]')).toBeNull();
});

it('drops the previous query before a changed folder, same-folder refresh, manual selection or watcher notice', async () => {
  await choose();
  const count = global().length;
  await click(button('Review folder'));
  const start = async () => {
    await click(byLabel('Find in changes'));
    expect(find()?.value).toBe('');
    type('b.txt');
    expect(match()?.textContent).toBe('b.txt');
  };
  await start();
  await click(byLabel('Previous untracked file'));
  expect(find()).toBeNull();
  expect(pane().textContent).toContain('a.txt');
  await start();
  const retired = find()!;
  await click(button('Change folder'));
  expect(document.activeElement).toBe(input());
  act(() => setFieldValue(input(), 'next', 4));
  let finish!: (value: SessionReview) => void;
  response = () => new Promise(resolve => { finish = resolve; });
  await click(button('Review folder'));
  expect(retired.isConnected).toBe(false);
  expect(container.textContent).not.toContain('content of');
  expect(reads()).toHaveLength(2);
  expect(reads()[1][1].folder).toBe('next');
  const next = reply('next');
  await act(async () => finish(next));
  expect(pane().getAttribute('aria-label')).toContain('next/a.txt');
  await start();
  response = async () => next;
  await click(button('Refresh'));
  expect(find()).toBeNull();
  expect(match()).toBeNull();
  await start();
  act(() => props.reviewWatch?.current?.record({ paths: [{ path: 'next/b.txt', kind: 'changed' }], truncated: false }));
  expect(container.textContent).toContain('out of date');
  expect(document.activeElement).toBe(button('Back to Uncommitted'));
  expect(find()).toBeNull();
  expect(pane()).toBeNull();
  expect(reads()).toHaveLength(3);
  expect(global()).toHaveLength(count);
});

it.each(['session', 'workspace', 'initial'])('cannot reuse a mounted search when its %s owner changes', async owner => {
  const initial = { folder, revision: 0 };
  const scope = { workspace, initial, sessionId: session };
  const renderFolder = async () => {
    await act(async () => root.render(createElement(StrictMode, null, createElement(ReviewUntrackedFolder,
      { ...scope, refreshKey: 0, choices: [folder], back: vi.fn(), expanded: false, onExpandedChange: vi.fn() }))));
  };
  await renderFolder();
  await click(byLabel('Find in changes'));
  type('b.txt');
  const old = find()!;
  expect(match()?.textContent).toBe('b.txt');
  if (owner === 'session') scope.sessionId = ticket;
  else if (owner === 'workspace') scope.workspace = '/work/other';
  else scope.initial = { ...initial, folder: 'sibling' };
  await renderFolder();
  expect(old.isConnected).toBe(false);
  expect(container.textContent).not.toContain(folder);
  expect(container.textContent).not.toContain('content of');
  expect(container.querySelector('.review-find-bar, [data-review-current], .untracked-files')).toBeNull();
  expect(reads()).toHaveLength(1);
  expect(global()).toHaveLength(0);
});

it('does not use raw fallback, binary data, headers or omitted content to match a term', async () => {
  response = async path => {
    const result = reply(path);
    result.files[0].diff = 'invalid raw fallback';
    result.files[1] = { ...result.files[1], binary: true, diff: '', additions: 0 };
    result.totals.additions = 1;
    return result;
  };
  await choose();
  await click(button('Review folder'));
  await click(byLabel('Find in changes'));
  type('fallback');
  expect(match()).toBeNull();
  expect(container.querySelector('.find-status')?.textContent).toContain('No matches');
  expect(container.querySelector('.find-status')?.textContent).toContain('partial');
  await click(byLabel('Next untracked file'));
  expect(pane().textContent).toContain('Binary file');
  expect(byLabel('Wrap diff lines')).toBeNull();
  expect(reads()).toHaveLength(1);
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
