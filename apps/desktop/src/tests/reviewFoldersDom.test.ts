// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { ReviewPanel, type ReviewPanelProps } from '../components/ReviewPanel';
import { reviewChanges, type ReviewFile, type SessionReview } from '../contract';
import { copyToClipboard } from '../lib/clipboard';

vi.mock('../contract', async load => ({
  ...await load<typeof import('../contract')>(), reviewChanges: vi.fn(),
}));
vi.mock('../lib/clipboard', () => ({ copyToClipboard: vi.fn() }));

const session = '10000000-1000-4000-8000-100000000001';
const dir = 'src/日本語';
const alpha = dir + '/alpha.txt';
const beta = dir + '/beta.txt';
const nested = 'src/nested/gamma.txt';
const deleted = 'tests/legacy.txt';
const moved = 'note.txt';

function file(path: string, status: ReviewFile['status']): ReviewFile {
  return {
    path, status, binary: false, truncated: false, additions: 1, deletions: 1,
    diff: ['--- a/' + path, '+++ b/' + path, '@@ -1 +1 @@', '-prior', '+reviewed ' + path, ''].join('\n'),
  };
}
const files = [
  file(alpha, 'modified'), file(beta, 'added'), file(nested, 'modified'), file(deleted, 'deleted'),
  { ...file(moved, 'renamed'), old_path: 'old/Café notes.txt' },
];
const review: SessionReview = {
  session_id: session, files, totals: { files: 5, additions: 5, deletions: 5, truncated: false },
  baseline: { snapshot_id: 'snapshot', created_at: 1, snapshots: 1 },
};

let root: Root;
let main: HTMLDivElement;
let props: ReviewPanelProps;
beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.mocked(reviewChanges).mockReset().mockResolvedValue(review);
  vi.mocked(copyToClipboard).mockReset().mockResolvedValue(true);
  main = document.createElement('div');
  document.body.append(main);
  root = createRoot(main);
  props = { open: true, sessionId: session, workspacePath: '/workspace', refreshKey: 0, onClose: vi.fn(), onQuote: vi.fn() };
});
afterEach(() => {
  act(() => root.unmount());
  main.remove();
  vi.unstubAllGlobals();
});

async function render(change: Partial<ReviewPanelProps> = {}) {
  props = { ...props, ...change };
  await act(async () => root.render(createElement(ReviewPanel, props)));
}
function node<T extends HTMLElement = HTMLElement>(selector: string) {
  const result = main.querySelector<T>(selector);
  if (!result) throw new Error('Missing ' + selector);
  return result;
}
const button = (label: string) => node<HTMLButtonElement>('button[aria-label="' + label + '"]');
const toggle = () => button('Group changed files by folder');
const tree = () => node('[role="tree"]');
const folder = (path: string) => node('[data-review-folder="' + path + '"]');
const item = (path: string) => node('[role="treeitem"][data-review-path="' + path + '"]');
const cursor = () => node('#' + tree().getAttribute('aria-activedescendant'));
const pane = () => node('.review-diff-pane');
const selected = () => pane().dataset.reviewPath;
const visible = () => Array.from(main.querySelectorAll<HTMLElement>('.review-row[data-review-path]'),
  row => row.dataset.reviewPath);
const click = (target: HTMLElement) => act(() => target.click());
function key(key: string, extra: KeyboardEventInit = {}, target = tree()) {
  const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...extra });
  act(() => {
    target.focus();
    target.dispatchEvent(event);
  });
  return event.defaultPrevented;
}
function type(value: string, input = node<HTMLInputElement>('.review-path-filter input')) {
  act(() => {
    input.focus();
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, value);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
}

it('resets the diff on a new tree file and keeps the position on folder and same-file actions', async () => {
  await render();
  click(toggle());
  const body = pane();
  body.scrollTop = 550;
  body.scrollLeft = 61;
  click(item(alpha));
  expect(selected()).toBe(alpha);
  expect([body.scrollTop, body.scrollLeft]).toEqual([550, 61]);
  click(folder(dir));
  expect([body.scrollTop, body.scrollLeft]).toEqual([550, 61]);
  click(folder(dir));
  click(item(beta));
  expect(selected()).toBe(beta);
  expect([pane().scrollTop, pane().scrollLeft]).toEqual([0, 0]);
  pane().scrollTop = 340;
  pane().scrollLeft = 19;
  expect(key('ArrowUp')).toBe(true);
  expect(selected()).toBe(alpha);
  expect([pane().scrollTop, pane().scrollLeft]).toEqual([0, 0]);
  expect(document.activeElement).toBe(tree());
  expect(reviewChanges).toHaveBeenCalledOnce();
});

it('keeps status grouping by default, original indices, exact selection, and one keyboard stop', async () => {
  await render();
  expect(toggle().getAttribute('aria-pressed')).toBe('false');
  expect(visible()).toEqual([alpha, nested, beta, deleted, moved]);
  click(toggle());
  expect(visible()).toEqual([nested, alpha, beta, deleted, moved]);
  expect(selected()).toBe(alpha);
  expect(cursor()).toBe(item(alpha));
  expect(item(alpha).getAttribute('aria-selected')).toBe('true');
  expect(item(beta).dataset.reviewIndex).toBe('2');
  expect(item(beta).getAttribute('aria-label')).toContain('Added, ' + beta);
  expect(tree().tabIndex).toBe(0);
  expect(Array.from(tree().children).every(child => (child as HTMLElement).tabIndex === -1)).toBe(true);
  expect(key('ArrowLeft')).toBe(true);
  expect(cursor()).toBe(folder(dir));
  expect(key('ArrowLeft')).toBe(true);
  expect(folder(dir).getAttribute('aria-expanded')).toBe('false');
  expect(folder(dir).getAttribute('aria-label')).toContain('contains current file');
  expect(selected()).toBe(alpha);
  expect(visible()).toEqual([nested, deleted, moved]);
  expect(key('ArrowRight')).toBe(true);
  expect(key('ArrowRight')).toBe(true);
  expect(cursor()).toBe(item(alpha));
  expect(key('ArrowDown')).toBe(true);
  expect(selected()).toBe(beta);
  expect(key('Enter')).toBe(true);
  expect(document.activeElement).toBe(pane());
  click(toggle());
  expect(visible()).toEqual([alpha, nested, beta, deleted, moved]);
  expect(selected()).toBe(beta);
  expect(reviewChanges).toHaveBeenCalledTimes(1);
});

it('reveals collapsed matches and steps through the tree in display order without changing patch scope', async () => {
  await render();
  click(toggle());
  click(folder('src'));
  expect(visible()).toEqual([deleted, moved]);
  click(button('Next changed file'));
  expect(selected()).toBe(beta);
  expect(cursor()).toBe(item(beta));
  click(folder('src'));
  click(button('Find in changes'));
  type('gamma.txt', node<HTMLInputElement>('.review-find-bar input'));
  expect(selected()).toBe(nested);
  expect(cursor()).toBe(item(nested));
  type('old\\Cafe\u0301 notes');
  expect(visible()).toEqual([moved]);
  expect(item(moved).textContent).toContain('from old/Café notes.txt');
  expect(node('.review-path-scope').textContent).toContain('Current file outside filter.');
  expect(selected()).toBe(nested);
  await act(async () => button('Copy patch').click());
  const expected = files.map(f => 'diff --git a/' + (f.old_path ?? f.path) + ' b/' + f.path + '\n' + f.diff);
  expect(copyToClipboard).toHaveBeenCalledExactlyOnceWith(expected.join(''), expect.any(Function), expect.any(HTMLElement), { exact: true });
  type('missing');
  expect(main.querySelector('[role="tree"]')).toBeNull();
  expect(node('.review-groups').textContent).toContain('No matching files');
  click(button('Clear file filter'));
  expect(cursor()).toBe(item(nested));
  expect(reviewChanges).toHaveBeenCalledTimes(1);
});

it('keeps folder focus separate from mentions, native modifiers, reading mode and IME', async () => {
  const insert = vi.fn();
  const prepare = vi.fn(() => ({ card: main, current: () => true, insert }));
  await render({ prepareMention: prepare });
  click(toggle());
  expect(key('ArrowDown', { isComposing: true })).toBe(false);
  expect(key('End', { ctrlKey: true })).toBe(false);
  expect(cursor()).toBe(item(alpha));
  expect(key('Enter', { shiftKey: true })).toBe(true);
  expect(prepare).toHaveBeenCalledWith('review', '/workspace', alpha);
  expect(key('Home')).toBe(true);
  expect(cursor()).toBe(folder('src'));
  expect(key(' ')).toBe(true);
  expect(key('Enter', { shiftKey: true })).toBe(false);
  expect(tree().hasAttribute('aria-keyshortcuts')).toBe(false);
  click(item(deleted));
  expect(key('Enter', { shiftKey: true })).toBe(false);
  await render({ readingKeys: true });
  expect(key('End')).toBe(false);
  expect(selected()).toBe(deleted);
  expect(insert).toHaveBeenCalledTimes(1);
  expect(prepare).toHaveBeenCalledTimes(1);
});

it('blocks file and folder navigation while a line comment is pending', async () => {
  await render();
  click(toggle());
  click(node('[data-review-comment-button="new:1"]'));
  const editor = node<HTMLTextAreaElement>('.review-comment-input');
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(editor, 'Keep me');
    editor.dispatchEvent(new Event('input', { bubbles: true }));
  });
  expect(toggle().disabled).toBe(true);
  expect(tree().getAttribute('aria-disabled')).toBe('true');
  expect(key('End')).toBe(false);
  click(item(beta));
  click(folder('src'));
  expect(selected()).toBe(alpha);
  expect(folder('src').getAttribute('aria-expanded')).toBe('true');
  expect(editor.isConnected).toBe(true);
  expect(editor.value).toBe('Keep me');
});

it('rejects stale presses, covered or inert trees, and stale results after changing sessions', async () => {
  await render();
  click(toggle());
  const old = item(beta);
  act(() => {
    old.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, isPrimary: true }));
    tree().scrollTop = 12;
    old.dispatchEvent(new MouseEvent('click', { detail: 1, bubbles: true, cancelable: true }));
  });
  expect(selected()).toBe(alpha);
  main.setAttribute('inert', '');
  click(old);
  main.removeAttribute('inert');
  const modal = document.createElement('dialog');
  modal.open = true;
  main.append(modal);
  click(old);
  modal.remove();
  expect(selected()).toBe(alpha);
  let resolve!: (r: SessionReview) => void;
  vi.mocked(reviewChanges).mockReturnValueOnce(new Promise(done => { resolve = done; }));
  await render({ refreshKey: 1 });
  const next = '10000000-1000-4000-8000-100000000002';
  vi.mocked(reviewChanges).mockResolvedValue({ ...review, session_id: next, files: [files[2], files[1]] });
  await render({ sessionId: next });
  expect(toggle().getAttribute('aria-pressed')).toBe('false');
  click(toggle());
  click(old);
  await act(async () => resolve(review));
  expect(old.isConnected).toBe(false);
  expect(selected()).toBe(nested);
  expect(visible()).toEqual([nested, beta]);
});

it('labels incomplete reviews, retains exact loaded counts, and falls back on ambiguous paths', async () => {
  vi.mocked(reviewChanges).mockResolvedValue({ ...review, totals: { ...review.totals, files: 42, truncated: true } });
  await render();
  click(toggle());
  expect(node('.review-truncated').textContent).toContain('Folders include only loaded files.');
  expect(folder('src').getAttribute('aria-label')).toContain('3 changed files');
  type('src/');
  expect(node('.review-path-total').textContent).toContain('3 of 5');
  expect(node('.review-path-scope').textContent).toContain('only to the 5 loaded files');
  vi.mocked(reviewChanges).mockResolvedValue({ ...review, files: [files[0], file(alpha, 'added')] });
  await render({ refreshKey: 1 });
  expect(main.querySelector('.review-folder-toggle')).toBeNull();
  expect(main.querySelector('[role="tree"]')).toBeNull();
  expect(button('Next changed file').disabled).toBe(true);
});
