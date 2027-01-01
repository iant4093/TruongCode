// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { ReviewPanel, type ReviewPanelProps } from '../components/ReviewPanel';
import { reviewPage, type ReviewSource, type SessionReview } from '../contract';
import * as clipboard from '../lib/clipboard';
import { subscribeToasts } from '../lib/toastBus';

const native = vi.hoisted(() => ({
  invoke: vi.fn<(name: string, args: Record<string, unknown>) => Promise<unknown>>(),
  save: vi.fn<() => Promise<string | null>>(),
}));
vi.mock('@tauri-apps/api/core', async load => ({
  ...await load<typeof import('@tauri-apps/api/core')>(), invoke: native.invoke,
}));
vi.mock('@tauri-apps/plugin-dialog', () => ({ save: native.save }));

const session = '10000000-1000-4000-8000-100000000001';
const alternate = '20000000-1000-4000-8000-200000000002';
const ticket = (id: number) => '30000000-1000-4000-8000-' + String(id).padStart(12, '0');
const workspace = '/workspace';
const file = (path: string) => ({
  path, status: 'modified' as const, binary: false, truncated: false, additions: 1, deletions: 1,
  diff: ['diff --git a/' + path + ' b/' + path, '--- a/' + path, '+++ b/' + path,
    '@@ -1 +1 @@', '-old', '+new ' + path, ''].join('\n'),
});
function page(number: number, owner: Partial<SessionReview> = {}, empty = false): SessionReview {
  const files = empty ? [] : [file('p' + number + '/a.txt'), file('p' + number + '/b.txt')];
  const source = owner.source ?? 'session';
  return {
    session_id: owner.session_id ?? session, source, ignore_whitespace: owner.ignore_whitespace ?? false,
    baseline: source === 'session' ? { snapshot_id: 'base', created_at: 4, snapshots: 3 } : null,
    base: source === 'branch' || source === 'committed' ? owner.base ?? 'main' : null,
    bases: ['main', 'release'], current_branch: 'topic', is_git: true, review_ticket: ticket(number),
    files, totals: { files: files.length, additions: files.length, deletions: files.length, truncated: true },
    page: { number, has_more: number < 3 },
  };
}

let host: HTMLDivElement;
let root: Root;
let props: ReviewPanelProps;
let issued: SessionReview;
const read = () => native.invoke.mock.calls.filter(([cmd]) => cmd === 'review_changes');
const steps = () => native.invoke.mock.calls.filter(([cmd]) => cmd === 'review_page');
const current = () => host.querySelector<HTMLElement>('[data-review-diff]')?.dataset.reviewPath;
const next = '[aria-label="Next page"]';
const previous = '[aria-label="Previous page"]';
const refresh = '[aria-label="Refresh changes"]';
const copyPatch = '[data-testid="review-copy-patch"]';
const savePatch = '[data-testid="review-export-patch"]';
const retry = '.review-state-error button';
const button = (selector: string) => host.querySelector<HTMLButtonElement>(selector)!;
async function render(change: Partial<ReviewPanelProps> = {}) {
  props = { ...props, ...change };
  await act(async () => root.render(createElement(ReviewPanel, props)));
}
async function click(selector: string) {
  const node = button(selector);
  expect(node?.disabled).toBe(false);
  await act(async () => { node.focus(); node.click(); });
}
function pending() {
  let resolve!: (reply: SessionReview) => void;
  const result = new Promise<SessionReview>(finish => { resolve = finish; });
  native.invoke.mockReturnValueOnce(result);
  return async (reply: SessionReview) => { await act(async () => resolve(reply)); };
}

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  native.invoke.mockReset().mockImplementation(async (cmd, args) => {
    if (cmd === 'review_changes') {
      issued = page(1, { session_id: args.sessionId as string, source: args.source as ReviewSource,
        base: args.base as string | null, ignore_whitespace: args.ignoreWhitespace as boolean });
      return issued;
    }
    if (cmd === 'review_page' && args.reviewTicket === issued.review_ticket) {
      issued = page(issued.page!.number + (args.direction === 'next' ? 1 : -1), issued);
      issued.review_ticket = ticket(steps().length + 1);
      return issued;
    }
    if (cmd === 'prepare_review_export') return ticket(90);
    if (cmd === 'export_reviewed_patch') return { path: args.path, files: 2, binary: 0, skipped: 0, truncated: 0 };
    throw new Error('Unexpected command');
  });
  native.save.mockReset().mockResolvedValue('/out/review.patch');
  props = { open: true, workspacePath: workspace, sessionId: session, sessionCreatedAt: 2,
    refreshKey: 0, onClose: vi.fn(), onQuote: vi.fn() };
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  localStorage.clear();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

it.each(['session', 'uncommitted', 'branch', 'committed'] as const)(
  'pages the exact %s comparison in both directions and restores focus at either edge', async source => {
    await render();
    if (source !== 'session') await click('[data-review-source="' + source + '"]');
    if (source === 'branch' || source === 'committed') {
      const select = host.querySelector<HTMLSelectElement>('.review-base-select')!;
      await act(async () => { select.value = 'release'; select.dispatchEvent(new Event('change', { bubbles: true })); });
      expect(issued.base).toBe('release');
    }
    if (source !== 'session') {
      await click('.review-whitespace-checkbox');
      expect(issued.ignore_whitespace).toBe(true);
    }
    const before = read().length;
    expect(button(previous).disabled).toBe(true);
    expect(current()).toBe('p1/a.txt');
    await click(next);
    expect(current()).toBe('p2/a.txt');
    expect(document.activeElement).toBe(button(next));
    await click(next);
    expect(current()).toBe('p3/a.txt');
    expect(button(next).disabled).toBe(true);
    expect(document.activeElement).toBe(button(previous));
    await click(previous);
    expect(current()).toBe('p2/a.txt');
    await click(previous);
    expect(current()).toBe('p1/a.txt');
    expect(document.activeElement).toBe(button(next));
    expect(read()).toHaveLength(before);
    expect(steps()).toEqual(['next', 'next', 'previous', 'previous'].map((direction, index) =>
      ['review_page', { reviewTicket: ticket(index + 1), direction }]));
    await click(refresh);
    expect(read()).toHaveLength(before + 1);
    expect(issued.source).toBe(source);
  },
);

it('keeps navigation on empty comparison pages without claiming a clean workspace', async () => {
  await render();
  await click('[data-review-source="uncommitted"]');
  issued = page(2, issued, true);
  native.invoke.mockResolvedValueOnce(issued);
  await click(next);
  expect(host.textContent).toContain('No changes to show on this page.');
  expect(host.textContent).not.toContain('Working tree is clean.');
  expect(button(previous).disabled).toBe(false);
  expect(button(next).disabled).toBe(false);
  expect(button(copyPatch).disabled).toBe(true);
  expect(button(savePatch).disabled).toBe(true);
  await click(next);
  expect(current()).toBe('p3/a.txt');
});

it('keeps path filtering on this page and binds the whole-page patch to its fresh ticket', async () => {
  const copy = vi.spyOn(clipboard, 'copyToClipboard').mockResolvedValue(true);
  const receipts: string[] = [];
  const stop = subscribeToasts((_, text) => receipts.push(text));
  try {
    await render();
    const filter = () => host.querySelector<HTMLInputElement>('[aria-label="Filter changed files"]')!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(filter(), 'p2/b.txt');
      filter().dispatchEvent(new Event('input', { bubbles: true }));
    });
    expect(host.textContent).toContain('No matching files');
    await click(next);
    expect(filter().value).toBe('p2/b.txt');
    expect(current()).toBe('p2/b.txt');
    expect(host.querySelectorAll('.review-row')).toHaveLength(1);
    expect(button(copyPatch).title).toContain('partial patch from page 2');
    await click(copyPatch);
    await click(savePatch);
    expect(copy.mock.calls[0]?.[0]).toBe(file('p2/a.txt').diff + file('p2/b.txt').diff);
    expect(native.save).toHaveBeenCalledWith(expect.objectContaining({ defaultPath: '/workspace/review-session-page-2.patch' }));
    expect(native.invoke).toHaveBeenCalledWith('prepare_review_export', { reviewTicket: ticket(2), scope: { kind: 'all' } });
    expect(receipts).toEqual(['Partial patch copied.', 'Partial patch saved to review.patch.']);
    await click(next);
    expect(host.textContent).toContain('No matching files');
    expect(current()).toBeUndefined();
    expect(button(previous).disabled).toBe(false);
  } finally { stop(); }
});

it('keeps both controls above the wrapping summary and inert until the page is acknowledged', async () => {
  await render();
  const bar = host.querySelector('.review-pages')!;
  const advance = button(next);
  const back = button(previous);
  expect(bar.compareDocumentPosition(host.querySelector('[data-review-sources]')!) &
    Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  const finish = pending();
  await click(next);
  expect(bar.getAttribute('aria-busy')).toBe('true');
  expect(button(next)).toBe(advance);
  expect(button(previous)).toBe(back);
  expect(advance.disabled && back.disabled).toBe(true);
  advance.click();
  back.click();
  expect(steps()).toHaveLength(1);
  await finish(page(2, {}, true));
  expect(bar.getAttribute('aria-busy')).toBe('false');
  expect(button(next)).toBe(advance);
  expect(button(previous)).toBe(back);
  expect(advance.disabled || back.disabled).toBe(false);
  expect(document.activeElement).toBe(advance);
});

it('retires the old diff, keeps one read in flight and respects focus moved outside the panel', async () => {
  await render();
  const finish = pending();
  const old = button(next);
  await click(next);
  expect(host.textContent).toContain('Loading page 2');
  expect(current()).toBeUndefined();
  expect(button(copyPatch).disabled).toBe(true);
  expect(button(savePatch).disabled).toBe(true);
  old.click();
  expect(steps()).toHaveLength(1);
  const editor = document.createElement('input');
  host.before(editor);
  try {
    editor.focus();
    await finish(page(2));
    expect(current()).toBe('p2/a.txt');
    expect(document.activeElement).toBe(editor);
  } finally { editor.remove(); }
});

it.each(['session', 'workspace', 'created', 'source', 'reload', 'closed'] as const)(
  'ignores a late reply after a %s change, including a switch back', async key => {
    await render();
    const initial = props;
    const finish = pending();
    await click(next);
    if (key === 'source') {
      await click('[data-review-source="uncommitted"]');
      await click('[data-review-source="session"]');
    } else {
      await render(key === 'session' ? { sessionId: alternate } : key === 'workspace' ? { workspacePath: '/other' }
        : key === 'created' ? { sessionCreatedAt: 4 } : key === 'reload' ? { refreshKey: 1 } : { open: false });
      await render(initial);
    }
    await finish(page(2));
    expect(current()).toBe('p1/a.txt');
    expect(steps()).toHaveLength(1);
  },
);

it('drops a rejected page and refreshes the original comparison from its first page', async () => {
  await render();
  await click('[data-review-source="branch"]');
  await click('.review-whitespace-checkbox');
  native.invoke.mockRejectedValueOnce(new Error('Unexpected path: /private/hidden'));
  await click(next);
  expect(host.textContent).not.toContain('private');
  expect(host.textContent).toContain('Refresh to start from the first page.');
  expect(button(copyPatch).disabled).toBe(true);
  expect(button(savePatch).disabled).toBe(true);
  expect(current()).toBeUndefined();
  expect(document.activeElement).toBe(button(retry));
  await click(retry);
  expect(current()).toBe('p1/a.txt');
  expect(read().at(-1)?.[1]).toMatchObject({ source: 'branch', ignoreWhitespace: true, expectedWorkspace: workspace });
  expect(steps()).toHaveLength(1);
});

it('leaves ordinary clipped reviews on their original path without inventing another page', async () => {
  native.invoke.mockResolvedValueOnce({ ...page(1), page: undefined });
  await render();
  expect(host.querySelector('.review-pages')).toBeNull();
  expect(button(copyPatch).getAttribute('aria-label')).toBe('Copy partial patch');
  expect(current()).toBe('p1/a.txt');
  expect(steps()).toHaveLength(0);
});

it('allows a clipped return to page one after the last overflow disappears', async () => {
  await render();
  await click(next);
  native.invoke.mockResolvedValueOnce({ ...page(1), review_ticket: ticket(3), page: { number: 1, has_more: false } });
  await click(previous);
  expect(button(previous).disabled).toBe(true);
  expect(button(next).disabled).toBe(true);
  expect(button(copyPatch).getAttribute('aria-label')).toBe('Copy partial patch');
  expect(host.querySelector('.review-pages')?.textContent).toContain('Page 1');
});

it('cannot advance from unsupported boundaries or send a forged direction', async () => {
  await expect(reviewPage(page(1), 'previous')).rejects.toThrow('Refresh Review');
  await expect(reviewPage(page(3), 'next')).rejects.toThrow('Refresh Review');
  await expect(reviewPage(page(2), 'down' as 'next')).rejects.toThrow('Refresh Review');
  await expect(reviewPage({ ...page(1), review_ticket: '' }, 'next')).rejects.toThrow('Refresh Review');
  expect(steps()).toHaveLength(0);
});

it('blocks held activation and a live draft from consuming a page ticket', async () => {
  await render();
  for (const init of [{ key: 'Enter', repeat: true }, { key: ' ', repeat: true }, { key: 'Enter', isComposing: true }]) {
    const event = new KeyboardEvent('keydown', { ...init, bubbles: true, cancelable: true });
    button(next).dispatchEvent(event);
    expect(event.defaultPrevented).toBe(true);
  }
  await click('.review-line-comment-button');
  expect(button(next).disabled).toBe(true);
  const draft = host.querySelector('textarea')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(draft, 'Do not lose this');
    draft.dispatchEvent(new Event('input', { bubbles: true }));
  });
  button(next).click();
  expect(draft.value).toBe('Do not lose this');
  expect(current()).toBe('p1/a.txt');
  expect(steps()).toHaveLength(0);
});

it.each([
  ['missing page', { page: undefined }],
  ['wrong page', { page: { number: 3, has_more: true } }],
  ['fractional page', { page: { number: 2.25, has_more: true } }],
  ['invalid navigation', { page: { number: 2, has_more: 1 } }],
  ['invalid ticket', { review_ticket: 'wrong' }],
  ['reused ticket', { review_ticket: ticket(1) }],
  ['different session', { session_id: alternate }],
  ['different source', { source: 'uncommitted', baseline: null }],
  ['changed whitespace', { ignore_whitespace: true }],
  ['changed branch', { current_branch: 'another' }],
  ['changed snapshot', { baseline: { snapshot_id: 'other', created_at: 4, snapshots: 3 } }],
  ['changed time', { baseline: { snapshot_id: 'base', created_at: 5, snapshots: 3 } }],
  ['changed snapshot count', { baseline: { snapshot_id: 'base', created_at: 4, snapshots: 4 } }],
  ['no longer partial', { totals: { ...page(2).totals, truncated: false } }],
  ['bad totals', { totals: { ...page(2).totals, files: 3 } }],
  ['duplicate paths', { files: [file('copy'), file('copy')] }],
  ['not relative', { files: [file('ok'), file('../unrelated')] }],
  ['not an array', { files: null }],
  ['reserved directory', { files: [file('ok'), file('nested/.git/index')] }],
  ['malformed label', { label: { value: 'invalid' } }],
  ['binary with text', { files: [file('ok'), { ...file('binary'), binary: true }] }],
  ['extra patch', { line_ending_patches: { unlisted: 'unexpected' } }],
] as const)('rejects a malformed continuation with %s', async (_, change) => {
  await render();
  native.invoke.mockResolvedValueOnce({ ...page(2), ...change });
  await click(next);
  expect(document.activeElement).toBe(button(retry));
  expect(current()).toBeUndefined();
  expect(button(copyPatch).disabled).toBe(true);
  expect(button(savePatch).disabled).toBe(true);
  expect(host.querySelector('.review-pages')).toBeNull();
  expect(steps()).toHaveLength(1);
});

it('rejects a changed effective base when the initial comparison used automatic detection', async () => {
  await render();
  await click('[data-review-source="committed"]');
  native.invoke.mockResolvedValueOnce(page(2, { source: 'committed', base: 'release' }));
  await click(next);
  expect(current()).toBeUndefined();
  expect(button(retry)).not.toBeNull();
});

it('refuses an out-of-order first receipt before displaying any rows', async () => {
  native.invoke.mockResolvedValueOnce(page(2));
  await render();
  expect(current()).toBeUndefined();
  expect(button(retry)).not.toBeNull();
  expect(steps()).toHaveLength(0);
});

it('does not present the page size as the total Review badge', async () => {
  const count = vi.fn();
  await render({ onCountChange: count });
  await click(next);
  expect(count).toHaveBeenCalledWith(null);
  expect(count).not.toHaveBeenCalledWith(2);
});

it('does not copy a replacement page on the release of an earlier button press', async () => {
  await render();
  const copy = vi.spyOn(clipboard, 'copyToClipboard').mockResolvedValue(true);
  const action = button(copyPatch);
  action.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, button: 0 }));
  await click(next);
  await act(async () => action.click());
  expect(copy).not.toHaveBeenCalled();
  await click(copyPatch);
  expect(copy.mock.calls[0]?.[0]).toBe(file('p2/a.txt').diff + file('p2/b.txt').diff);
});
