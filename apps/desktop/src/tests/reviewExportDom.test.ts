// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { ReviewPanel, type ReviewPanelProps } from '../components/ReviewPanel';
import { reviewChanges, type SessionReview } from '../contract';
import { subscribeToasts } from '../lib/toastBus';

const native = vi.hoisted(() => ({
  invoke: vi.fn<(name: string, args: Record<string, unknown>) => Promise<unknown>>(),
  save: vi.fn<() => Promise<string | null>>(),
}));
vi.mock('@tauri-apps/api/core', async (load) => ({
  ...await load<typeof import('@tauri-apps/api/core')>(), invoke: native.invoke,
}));
vi.mock('@tauri-apps/plugin-dialog', () => ({ save: native.save }));

const session = '10000000-1000-4000-8000-100000000001';
const workspace = '/work/one';
const reviewTicket = '20000000-1000-4000-8000-100000000002';
const saveTicket = '30000000-1000-4000-8000-100000000003';
const destination = '/out/review.patch';
const files = ['a.txt', 'b.txt'].map((path) => ({
  path, status: 'modified' as const, binary: false, truncated: false, additions: 1, deletions: 1,
  diff: ['--- a/' + path, '+++ b/' + path, '@@ -1 +1 @@', '-prior', '+reviewed ' + path, ''].join('\n'),
}));
const source: SessionReview = {
  session_id: session, source: 'session', ignore_whitespace: false, review_ticket: reviewTicket,
  files, totals: { files: 2, additions: 2, deletions: 2, truncated: false },
  baseline: { snapshot_id: 'snapshot', created_at: 1, snapshots: 1 }, is_git: true,
};
const saved = { path: destination, files: 1, bytes: 12, binary: 0, skipped: 0, truncated: 0 };
const committed = () => native.invoke.mock.calls.filter(([name]) => name === 'export_reviewed_patch');
const approvals = () => native.invoke.mock.calls.filter(([name]) => name === 'prepare_review_export');
const deferred = <T>() => {
  let finish!: (value: T) => void;
  const promise = new Promise<T>((resolve) => { finish = resolve; });
  return { finish, promise };
};

let root: Root;
let container: HTMLDivElement;
let props: ReviewPanelProps;
let unsubscribe: () => void;
let toasts: string[];
const render = async (next: Partial<ReviewPanelProps> = {}) => {
  props = { ...props, ...next };
  await act(async () => { root.render(createElement(ReviewPanel, props)); });
};
const click = async (selector: string) => {
  const button = container.querySelector<HTMLButtonElement>(selector);
  expect(button?.disabled).toBe(false);
  await act(async () => { button?.click(); });
};
const fileExport = '[data-testid="review-export-file-patch"]';
const allExport = '[data-testid="review-export-patch"]';

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  native.invoke.mockReset().mockImplementation(async (command, args) => {
    if (command === 'review_changes') {
      return { ...source, source: args.source, session_id: args.sessionId, ignore_whitespace: args.ignoreWhitespace };
    }
    if (command === 'prepare_review_export') return saveTicket;
    if (command === 'export_reviewed_patch') return args.path === null ? null : saved;
    throw new Error('Unexpected command');
  });
  native.save.mockReset().mockResolvedValue(destination);
  toasts = [];
  unsubscribe = subscribeToasts((kind) => toasts.push(kind));
  props = { open: true, workspacePath: workspace, sessionId: session,
    refreshKey: 0, onClose: vi.fn(), onQuote: vi.fn() };
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  unsubscribe();
  container.remove();
  localStorage.clear();
  vi.unstubAllGlobals();
  expect(native.invoke.mock.calls.some(([name]) => name === 'export_review_patch')).toBe(false);
});

it('binds the displayed owner, pins the selected scope before Save and sends only the approval and destination', async () => {
  await render();
  expect(native.invoke).toHaveBeenCalledWith('review_changes', {
    source: 'session', base: null, sessionId: session, ignoreWhitespace: false, expectedWorkspace: workspace,
  });
  await click('.review-row[data-review-path="b.txt"]');
  await click(fileExport);
  await vi.waitFor(() => expect(committed()).toHaveLength(1));
  expect(approvals()).toEqual([['prepare_review_export', { reviewTicket, scope: { kind: 'file', path: 'b.txt' } }]]);
  expect(native.invoke.mock.invocationCallOrder[1]).toBeLessThan(native.save.mock.invocationCallOrder[0]);
  expect(committed()).toEqual([['export_reviewed_patch', { saveTicket, path: destination }]]);
  expect(toasts).toEqual(['success']);
  native.save.mockResolvedValueOnce(null);
  await click(allExport);
  expect(approvals().at(-1)).toEqual(['prepare_review_export', { reviewTicket, scope: { kind: 'all' } }]);
  expect(committed().at(-1)).toEqual(['export_reviewed_patch', { saveTicket, path: null }]);
  expect(toasts).toEqual(['success']);
  expect(JSON.stringify(localStorage)).not.toContain(reviewTicket);
  expect(container.innerHTML).not.toContain(saveTicket);
});

it('never opens a picker for a stale preflight or an approval returned to a different chat', async () => {
  await render();
  native.invoke.mockRejectedValueOnce(new Error('The review changed.'));
  await click(allExport);
  expect(native.save).not.toHaveBeenCalled();
  expect(toasts).toEqual(['error']);
  const pending = deferred<string>();
  native.invoke.mockReturnValueOnce(pending.promise);
  await click(allExport);
  await render({ sessionId: '40000000-1000-4000-8000-100000000004' });
  await act(async () => pending.finish(saveTicket));
  expect(native.save).not.toHaveBeenCalled();
  expect(committed()).toEqual([['export_reviewed_patch', { saveTicket, path: null }]]);
  expect(toasts).toEqual(['error']);
});

it.each(['selected file', 'workspace', 'source', 'closed tab', 'refresh', 'unmount'])(
  'discards a pending dialog on %s changes even if a path later arrives',
  async (change) => {
    const pending = deferred<string>();
    native.save.mockReturnValueOnce(pending.promise);
    await render();
    await click(fileExport);
    await vi.waitFor(() => expect(native.save).toHaveBeenCalledTimes(1));
    expect(container.querySelector<HTMLButtonElement>(allExport)?.disabled).toBe(true);
    if (change === 'selected file') {
      await click('.review-row[data-review-path="b.txt"]');
      await click('.review-row[data-review-path="a.txt"]');
    } else if (change === 'workspace') {
      await render({ workspacePath: '/work/two' });
    } else if (change === 'source') {
      await click('[data-review-source="uncommitted"]');
    } else if (change === 'closed tab') {
      await render({ open: false });
      await render({ open: true });
    } else if (change === 'refresh') {
      await render({ refreshKey: 2 });
    } else {
      await act(async () => root.render(null));
    }
    if (change !== 'unmount') {
      expect(container.querySelector<HTMLButtonElement>(allExport)?.disabled).toBe(true);
    }
    await act(async () => pending.finish(destination));
    expect(committed()).toEqual([['export_reviewed_patch', { saveTicket, path: null }]]);
    expect(toasts).toEqual([]);
  },
);

it('rejects missing and mismatched replies without an unbound retry or displaying the patch', async () => {
  for (const invalid of [
    { review_ticket: undefined }, { review_ticket: 'bad' }, { session_id: 'other' },
    { source: 'uncommitted' }, { ignore_whitespace: true },
  ]) {
    native.invoke.mockResolvedValueOnce({ ...source, ...invalid });
    await expect(reviewChanges('session', null, session, false, undefined, workspace)).rejects.toThrow('Refresh Review');
  }
  await expect(reviewChanges('session', null, session, false, undefined, '')).rejects.toThrow('Refresh Review');
  expect(native.invoke).toHaveBeenCalledTimes(5);
  native.invoke.mockResolvedValueOnce({ ...source, review_ticket: null });
  await render();
  expect(container.textContent).toContain('Refresh Review');
  expect(container.textContent).not.toContain('reviewed a.txt');
  expect(native.save).not.toHaveBeenCalled();
});

it('rechecks the reply after the dialog and never announces success on a rejected or missing write', async () => {
  await render();
  native.invoke.mockResolvedValueOnce(saveTicket).mockRejectedValueOnce('The review changed.');
  await click(allExport);
  await vi.waitFor(() => expect(toasts).toEqual(['error']));
  native.invoke.mockResolvedValueOnce(saveTicket).mockResolvedValueOnce(null);
  await click(fileExport);
  expect(toasts).toEqual(['error', 'error']);
});

it('never promotes a plain browser preview to a native save if the host changes', async () => {
  Reflect.deleteProperty(window, '__TAURI_INTERNALS__');
  native.invoke.mockResolvedValueOnce({ ...source, review_ticket: undefined });
  await render();
  expect(native.invoke).toHaveBeenCalledWith('review_changes', {
    source: 'session', base: null, sessionId: session, ignoreWhitespace: false,
  });
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  await click(fileExport);
  expect(approvals()).toEqual([]);
  expect(native.save).not.toHaveBeenCalled();
  await render({ refreshKey: 1 });
  expect(native.invoke).toHaveBeenLastCalledWith('review_changes', {
    source: 'session', base: null, sessionId: session, ignoreWhitespace: false, expectedWorkspace: workspace,
  });
  await click(allExport);
  await vi.waitFor(() => expect(committed()).toEqual([['export_reviewed_patch', { saveTicket, path: destination }]]));
});

it('does not copy or save an older result during refresh or after a failed owner check', async () => {
  const copy = () => container.querySelector<HTMLButtonElement>('[data-testid="review-copy-patch"]');
  const save = () => container.querySelector<HTMLButtonElement>(allExport);
  await render();
  expect(copy()?.disabled).toBe(false);
  expect(save()?.disabled).toBe(false);
  const pending = deferred<SessionReview>();
  native.invoke.mockReturnValueOnce(pending.promise);
  await render({ refreshKey: 1 });
  expect(copy()?.disabled).toBe(true);
  expect(save()?.disabled).toBe(true);
  await act(async () => pending.finish({ ...source, session_id: 'wrong' }));
  expect(container.textContent).toContain('different review');
  expect(container.querySelector('[data-review-diff]')).toBeNull();
  expect(copy()?.disabled).toBe(true);
  expect(save()?.disabled).toBe(true);
  expect(approvals()).toEqual([]);
});
