// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { ReviewPanel, type ReviewPanelProps } from '../components/ReviewPanel';
import { readCommittedReviewContext, type ReviewFile, type SessionReview } from '../contract';

const invoke = vi.hoisted(() => vi.fn<(name: string, args: Record<string, unknown>) => Promise<unknown>>());
vi.mock('@tauri-apps/api/core', async (load) => ({
  ...await load<typeof import('@tauri-apps/api/core')>(), invoke,
}));
const save = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/plugin-dialog', () => ({ save }));

const session = '10000000-1000-4000-8000-100000000001';
const ticket = '20000000-1000-4000-8000-100000000002';
const saveTicket = '30000000-1000-4000-8000-100000000003';
const command = 'read_committed_review_context';
const path = 'docs/你好 world.txt';
const prefix = ['diff --git a/' + path + ' b/' + path, 'index abcd..1234 100755',
  '--- a/' + path + '\t', '+++ b/' + path + '\t', ''].join('\n');
const edit = '-old\n+new\n';
const last = ' known\n-previous\n+change\n\\ No newline at end of file\n';
const patch = prefix + '@@ -2 +2 @@\n' + edit + '@@ -5,2 +5,2 @@ end\n' + last;
const expanded = prefix + '@@ -1,6 +1,6 @@\n historical line\n' + edit + ' middle\n \n' + last;
const reply = { review_ticket: ticket, path, diff: expanded };
const file: ReviewFile = { path, status: 'modified', additions: 2, deletions: 2, binary: false,
  truncated: false, diff: patch };
const second = { ...file, path: 'other.txt', diff: patch.replaceAll(path, 'other.txt') };
const payload: SessionReview = {
  session_id: session, source: 'committed', ignore_whitespace: false, review_ticket: ticket,
  files: [file, second], totals: { files: 2, additions: 4, deletions: 4, truncated: false },
  base: 'main', bases: ['main', 'release'], current_branch: 'topic', is_git: true, baseline: null,
};
const reads = () => invoke.mock.calls.filter(([name]) => name === command);
let root: Root;
let pane: HTMLDivElement;
let props: ReviewPanelProps;
let context: () => Promise<unknown>;
let review: SessionReview;

async function render(update: Partial<ReviewPanelProps> = {}) {
  props = { ...props, ...update };
  await act(async () => { root.render(createElement(ReviewPanel, props)); });
}
const button = () => pane.querySelector<HTMLButtonElement>('button.review-commit-context');
const text = () => pane.querySelector('.review-diff-view')?.textContent ?? '';
async function click(selector: string) {
  const control = pane.querySelector<HTMLButtonElement>(selector);
  expect(control?.disabled).toBe(false);
  await act(async () => { control?.click(); });
}
async function begin() {
  await render();
  expect(button()).toBeNull();
  await click('[data-review-source="committed"]');
  expect(pane.querySelector('.review-open-file, .review-context, .review-image')).toBeNull();
  expect(reads()).toHaveLength(0);
}
const toggle = () => click('.review-commit-context');
beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  review = payload;
  props = { open: true, sessionId: session, sessionCreatedAt: 1, refreshKey: 0,
    workspacePath: '/work/one', onQuote: vi.fn(), onClose: vi.fn() };
  pane = document.createElement('div');
  document.body.appendChild(pane);
  root = createRoot(pane);
  context = async () => reply;
  invoke.mockReset().mockImplementation(async (name, args) => {
    if (name === 'review_changes') return args.source === 'committed' ? review : {
      ...payload, source: args.source, base: null, review_ticket: saveTicket, session_id: args.sessionId,
    };
    if (name === command) return context();
    if (name === 'prepare_review_export') return saveTicket;
    if (name === 'export_reviewed_patch') return null;
    throw new Error('Unexpected operation');
  });
  save.mockReset().mockResolvedValue(null);
});
afterEach(() => {
  act(() => root.unmount());
  pane.remove();
  window.getSelection()?.removeAllRanges();
  localStorage.clear();
  vi.unstubAllGlobals();
  expect(invoke.mock.calls.every(([name]) =>
    [command, 'review_changes', 'prepare_review_export', 'export_reviewed_patch'].includes(name))).toBe(true);
});

it('explicitly expands the reviewed commit and preserves Find, line anchors and the unexpanded export ticket', async () => {
  await begin();
  expect(button()?.title).toBe('Show unchanged lines from the reviewed commit');
  expect(button()?.getAttribute('aria-label')).toBe('Commit context');
  await click('[aria-label="Find in changes"]');
  const field = pane.querySelector<HTMLInputElement>('.review-find-bar input')!;
  act(() => {
    field.focus();
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field, 'historical line');
    field.dispatchEvent(new Event('input', { bubbles: true }));
  });
  expect(text()).not.toContain('historical line');
  await toggle();
  expect(reads()).toEqual([[command, { reviewTicket: ticket, path }]]);
  expect(button()?.getAttribute('aria-pressed')).toBe('true');
  expect(document.activeElement).toBe(field);
  expect(pane.querySelector('[data-review-anchor="new:1"] [data-review-current]')?.textContent).toBe('historical line');
  expect(pane.querySelector('[data-review-anchor="old:6"] .diff-text')?.textContent).toBe('previous');
  await click('[data-testid="review-export-file-patch"]');
  await vi.waitFor(() => expect(invoke).toHaveBeenCalledWith('prepare_review_export', {
    reviewTicket: ticket, scope: { kind: 'file', path },
  }));
  expect(JSON.stringify(invoke.mock.calls)).not.toContain('historical line');
  expect(JSON.stringify(localStorage)).not.toContain('historical line');
  await toggle();
  expect(text()).not.toContain('historical line');
  expect(reads()).toHaveLength(1);
});

it.each(['cancel', 'row change', 'owner', 'workspace', 'refresh', 'source', 'hide', 'selection', 'modal'])(
  'retires a pending context request on %s', async reason => {
    let finish!: () => void;
    context = () => new Promise(resolve => { finish = () => resolve(reply); });
    await begin();
    await toggle();
    expect(button()?.textContent).toBe('Cancel');
    if (reason === 'cancel') await toggle();
    if (reason === 'owner') await render({ sessionCreatedAt: 2 });
    if (reason === 'workspace') await render({ workspacePath: '/work/another' });
    if (reason === 'refresh') await render({ refreshKey: 1 });
    if (reason === 'source') await click('[data-review-source="session"]');
    if (reason === 'row change') {
      await click('.review-row[data-review-path="other.txt"]');
      await click('.review-row:first-of-type');
    }
    if (reason === 'selection') {
      const range = new Range();
      range.selectNodeContents(pane.querySelector('.diff-text')!);
      window.getSelection()?.addRange(range);
    }
    if (reason === 'modal') pane.setAttribute('inert', '');
    if (reason === 'hide') {
      const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(true);
      act(() => { document.dispatchEvent(new Event('visibilitychange')); });
      hidden.mockRestore();
    }
    await act(async () => { finish(); });
    expect(text()).not.toContain('historical line');
    expect(button()?.getAttribute('aria-pressed')).not.toBe('true');
    expect(reads()).toHaveLength(1);
  });

it.each([
  ['different path', { ...reply, path: second.path }],
  ['stale ticket', { ...reply, review_ticket: saveTicket }],
  ['different index', { ...reply, diff: expanded.replace('1234', 'eeaa') }],
  ['different change', { ...reply, diff: expanded.replace('+change', '+wrong') }],
  ['different visible context', { ...reply, diff: expanded.replace(' known', ' not shown') }],
  ['different line', { ...reply, diff: expanded.replace(' historical line\n', '').replace(' middle', ' historical line\n middle') }],
  ['changed end of file', { ...reply, diff: expanded.replace('\\ No newline at end of file\n', '') }],
  ['different counts', { ...reply, diff: expanded.replace('+1,6', '+1,7') }],
  ['unaccounted footer', { ...reply, diff: expanded + ' trailer\n' }],
  ['control text', { ...reply, diff: expanded.replace(' middle', ' middle\u001b') }],
  ['malformed hunk', { ...reply, diff: expanded.replace('+1,6 @@', '+1,6 @@ other') }],
  ['oversized rows', { ...reply, diff: expanded.replace(' middle', ' 界'.repeat(2000)) }],
  ['oversized reply', { ...reply, diff: expanded.replace(' middle', ' 界\n'.repeat(20000)) }],
  ['missing body', { review_ticket: ticket, path }],
])('refuses %s without falling back to the working tree', async (_, response) => {
  context = async () => response;
  await begin();
  await toggle();
  expect(text()).not.toContain('historical line');
  expect(pane.textContent).toContain('The review changed. Refresh Review');
  expect(reads()).toHaveLength(1);
});

it.each(['partial', 'whitespace', 'rename', 'duplicate', 'binary', 'old path', 'mode', 'secret', 'missing ticket', 'missing owner'])(
  'does not offer expansion for %s', async value => {
    const files = [{ ...file }, { ...second }];
    review = { ...review, files };
    if (value === 'partial') review.totals = { ...review.totals, truncated: true };
    if (value === 'whitespace') review.ignore_whitespace = true;
    if (value === 'rename') files[0].status = 'renamed';
    if (value === 'duplicate') files[1].path = path;
    if (value === 'binary') files[0].binary = true;
    if (value === 'old path') files[1].old_path = path;
    if (value === 'mode') files[0].diff = patch.replace('100755', '120000');
    if (value === 'secret') {
      files[0].path = 'secrets/config.txt';
      files[0].diff = patch.replaceAll(path, files[0].path);
    }
    if (value === 'missing ticket') delete review.review_ticket;
    if (value === 'missing owner') props.sessionCreatedAt = undefined;
    await begin();
    // Modified rows sort ahead of renamed rows. Exercise the renamed
    // file itself rather than the valid peer selected on first load.
    if (value === 'rename') await click('.review-row[data-review-path="' + path + '"]');
    expect(button()).toBeNull();
  });

it('never retries, echoes native errors or requests worktree data for a null body', async () => {
  await begin();
  context = async () => { throw new Error('private path'); };
  await toggle();
  expect(pane.textContent).toContain('Full context is unavailable for this file.');
  expect(pane.textContent).not.toContain('private path');
  context = async () => ({ ...reply, diff: null });
  await toggle();
  expect(pane.textContent).toContain('All lines are already shown.');
  expect(reads()).toHaveLength(2);
});

it('checks the ticket and literal relative path before invoking the historical command', async () => {
  for (const invalid of ['../file', './file', 'C:other', '/tmp/file', 'a/.git/config', 'a\\b', 'file\tname']) {
    await expect(readCommittedReviewContext(ticket, invalid)).rejects.toThrow('Refresh Review');
  }
  await expect(readCommittedReviewContext('not a ticket', path)).rejects.toThrow('Refresh Review');
  expect(invoke).not.toHaveBeenCalled();
});
