// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { ReviewPanel, type ReviewPanelProps } from '../components/ReviewPanel';
import { reviewChanges, type SessionReview } from '../contract';
import { subscribeToasts } from '../lib/toastBus';
import * as clipboard from '../lib/clipboard';
import { REVIEW_BACKUP_KEY } from '../lib/reviewRecovery';
import { REVIEW_COMMENTS_STORAGE_KEY } from '../lib/reviewComments';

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

it.each(['refresh', 'session', 'file', 'closed', 'newer copy'] as const)(
  'retires delayed patch fallbacks and feedback after %s, even when the original bytes return', async (change) => {
    const pending = deferred<boolean>();
    const copy = vi.spyOn(clipboard, 'copyToClipboard').mockReturnValueOnce(pending.promise).mockResolvedValue(true);
    try {
      await render();
      const target = change === 'file' ? '.review-copy-file-patch' : '[data-testid="review-copy-patch"]';
      await click(target);
      const [, guard, anchor, options] = copy.mock.calls[0]!;
      expect(guard?.()).toBe(true);
      expect(anchor).toBe(container.querySelector(target));
      expect(options).toEqual({ exact: true });
      if (change === 'refresh') await render({ refreshKey: 1 });
      if (change === 'session') {
        await render({ sessionId: '10000000-1000-4000-8000-100000000002' });
        await render({ sessionId: session });
      }
      if (change === 'file') {
        await click('.review-row[data-review-path="b.txt"]');
        await click('.review-row[data-review-path="a.txt"]');
      }
      if (change === 'closed') {
        await render({ open: false });
        await render({ open: true });
      }
      if (change === 'newer copy') await click('.review-copy-file-patch');
      expect(guard?.()).toBe(false);
      const expected = change === 'newer copy' ? ['success'] : [];
      expect(toasts).toEqual(expected);
      await act(async () => pending.finish(change !== 'file'));
      expect(toasts).toEqual(expected);
      await click(target);
      expect(toasts).toEqual([...expected, 'success']);
      expect(approvals()).toEqual([]);
    } finally { copy.mockRestore(); }
  },
);

it('checks the exact saved backup and open disclosure again after a delayed copy', async () => {
  const backup = (raw: string) => JSON.stringify({
    version: 1, records: [{ key: REVIEW_COMMENTS_STORAGE_KEY, raw }],
  });
  const first = backup('broken 🧪\r\n'), second = backup('changed');
  localStorage.setItem(REVIEW_BACKUP_KEY, first);
  await render();
  const disclosure = container.querySelector<HTMLDetailsElement>('.review-backup')!;
  disclosure.open = true;
  const pending = deferred<boolean>();
  const copy = vi.spyOn(clipboard, 'copyToClipboard').mockReturnValueOnce(pending.promise).mockResolvedValue(true);
  try {
    await click('.review-backup button');
    expect(copy).toHaveBeenCalledExactlyOnceWith(first, expect.any(Function), expect.any(HTMLElement), { exact: true });
    const guard = copy.mock.calls[0]![1]!;
    expect(guard()).toBe(true);
    disclosure.open = false;
    expect(guard()).toBe(false);
    localStorage.setItem(REVIEW_BACKUP_KEY, second);
    disclosure.open = true;
    expect(guard()).toBe(false);
    await act(async () => pending.finish(true));
    expect(toasts).toEqual([]);
    await click('.review-backup button');
    expect(copy).toHaveBeenLastCalledWith(second, expect.any(Function), expect.any(HTMLElement), { exact: true });
    expect(toasts).toEqual(['success']);
  } finally { copy.mockRestore(); }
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

const contextButton = '.review-context';
const contextual = files.map((file) => {
  const header = ['diff --git a/' + file.path + ' b/' + file.path, 'index 1122..3344 100644',
    '--- a/' + file.path, '+++ b/' + file.path, ''].join('\n');
  const edit = '-prior\n+reviewed ' + file.path + '\n';
  return {
    ...file,
    diff: header + '@@ -5 +5 @@\n' + edit,
    full: header + '@@ -1,7 +1,7 @@\n hidden line\n reviewed nearby\n \n top\n' + edit + ' bottom\n end\n',
  };
});
const first = contextual[0]!;
const response = { review_ticket: reviewTicket, path: first.path, diff: first.full };

function enableContext(body: () => Promise<unknown>, change: Partial<SessionReview> = {}) {
  const standard = native.invoke.getMockImplementation()!;
  const wire = contextual.map(({ full: _full, ...file }) => file);
  native.invoke.mockImplementation(async (name, args) => {
    if (name === 'read_review_context') return body();
    const result = await standard(name, args);
    return name === 'review_changes' ? { ...(result as SessionReview), files: wire, ...change } : result;
  });
}

const contexts = () => native.invoke.mock.calls.filter(([name]) => name === 'read_review_context');
const diffText = () => container.querySelector('.review-diff-view')?.textContent ?? '';

it.each([
  ['open', '.review-open-file'], ['copy', '.review-copy-file-patch'], ['export', fileExport],
  ['context', contextButton], ['collapse', '.review-collapse-file'], ['mark', '.review-mark-file input'],
])('requires a fresh %s press after changing the selected file, including a round trip', async (action, selector) => {
  enableContext(async () => response);
  const open = vi.fn();
  const copy = vi.spyOn(clipboard, 'copyToClipboard').mockResolvedValue(true);
  try {
    await render({ navigation: { workspace, open } });
    const button = container.querySelector<HTMLButtonElement | HTMLInputElement>(selector)!;
    const file = () => container.querySelector<HTMLElement>('.review-diff-pane')!.dataset.reviewPath;
    const key = (type: string, key: string) => new KeyboardEvent(type, { bubbles: true, cancelable: true, key });
    button.focus();
    for (const input of ['Space', 'mouse', 'touch']) {
      for (const roundTrip of [false, true]) {
        const pointer = (type: string) => new PointerEvent(type, {
          bubbles: true, cancelable: true, pointerType: input, pointerId: 4, isPrimary: true,
          button: 0, detail: type === 'click' ? 1 : 0,
        });
        const before = file();
        const down = input === 'Space' ? key('keydown', ' ') : pointer('pointerdown');
        act(() => { button.dispatchEvent(down); });
        const change = async () => {
          // The checkbox keeps its native arrows. Another input can
          // still change rows while its press is held.
          if (action === 'mark') await click('#review-file-' + (file() === 'a.txt' ? 1 : 0));
          else act(() => { button.dispatchEvent(key('keydown', 'ArrowDown')); });
        };
        await change();
        expect(file()).not.toBe(before);
        if (roundTrip) {
          await change();
          expect(file()).toBe(before);
        }
        expect(document.activeElement).toBe(button);
        await act(async () => {
          if (input === 'Space') {
            const repeat = new KeyboardEvent('keydown', { key: ' ', repeat: true, bubbles: true, cancelable: true });
            button.dispatchEvent(repeat);
            expect(repeat.defaultPrevented).toBe(true);
          }
          const up = input === 'Space' ? key('keyup', ' ') : pointer('pointerup');
          button.dispatchEvent(up);
          if (input === 'touch') button.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, button: 0 }));
          if (input !== 'Space') button.dispatchEvent(pointer('click'));
          else if (!down.defaultPrevented && !up.defaultPrevented) button.click();
        });
        expect(document.activeElement).toBe(button);
        expect(open).not.toHaveBeenCalled();
        expect(copy).not.toHaveBeenCalled();
        expect(approvals()).toEqual([]);
        expect(contexts()).toEqual([]);
        expect(native.save).not.toHaveBeenCalled();
        expect(container.querySelector('.review-collapse-file')?.getAttribute('aria-expanded')).toBe('true');
        expect(container.querySelector<HTMLInputElement>('.review-mark-file input')?.checked).toBe(false);
      }
    }
    // Assistive activation needs no preceding pointer or keyboard event.
    const current = file();
    await click(selector);
    if (action === 'open') expect(open).toHaveBeenCalledWith(expect.objectContaining({ path: current }), button);
    if (action === 'copy') expect(copy).toHaveBeenCalledWith(expect.stringContaining('+++ b/' + current), expect.any(Function), expect.any(HTMLElement), { exact: true });
    if (action === 'context') expect(contexts()).toEqual([['read_review_context', { reviewTicket, path: current }]]);
    if (action === 'export') expect(approvals()).toEqual([['prepare_review_export', {
      reviewTicket, scope: { kind: 'file', path: current },
    }]]);
    if (action === 'collapse') expect(button.getAttribute('aria-expanded')).toBe('false');
    if (action === 'mark') expect((button as HTMLInputElement).checked).toBe(true);
  } finally {
    copy.mockRestore();
  }
});

it('exports only the committed display receipt without making a working-tree context request', async () => {
  const ticket = '44444444-2222-4111-8111-111111111111';
  enableContext(async () => response, { bases: ['main'] });
  await render();
  expect(container.querySelector('button.review-context')).not.toBeNull();
  native.invoke.mockResolvedValueOnce({ ...source, files: contextual, review_ticket: ticket,
    source: 'committed', baseline: null, base: 'main', bases: ['main'], current_branch: 'feature' });
  await click('[data-review-source="committed"]');
  expect(native.invoke).toHaveBeenLastCalledWith('review_changes', {
    source: 'committed', base: null, sessionId: session, ignoreWhitespace: false, expectedWorkspace: workspace,
  });
  expect(container.querySelector('button.review-context')).toBeNull();
  expect(contexts()).toEqual([]);
  await click(allExport);
  await vi.waitFor(() => expect(committed()).toHaveLength(1));
  expect(approvals()).toEqual([['prepare_review_export', { reviewTicket: ticket, scope: { kind: 'all' } }]]);
  expect(native.save).toHaveBeenCalledWith(expect.objectContaining({ defaultPath: workspace + '/review-committed.patch' }));
  expect(committed()).toEqual([['export_reviewed_patch', { saveTicket, path: destination }]]);
  expect(contexts()).toEqual([]);
});

it('rejects stale or unsupported committed replies and never retries with Branch', async () => {
  const current = { ...source, source: 'committed', baseline: null, base: 'origin/main', current_branch: 'topic' };
  const run = (base: string | null) => reviewChanges('committed', base, session, false, undefined, workspace);
  for (const update of [{ source: 'branch' }, { baseline: source.baseline }, { is_git: false },
    { session_id: saveTicket }, { review_ticket: undefined }, { ignore_whitespace: true },
    { base: 'different' }, { base: '' }, { base: null }, { current_branch: 'bad\\path' }]) {
    native.invoke.mockResolvedValueOnce({ ...current, ...update });
    await expect(run('origin/main')).rejects.toThrow('Refresh Review');
  }
  native.invoke.mockResolvedValueOnce({ ...current, base: null });
  await expect(run(null)).rejects.toThrow('Refresh Review');
  const calls = native.invoke.mock.calls.length;
  await expect(run('bad/../main')).rejects.toThrow('Refresh Review');
  expect(native.invoke).toHaveBeenCalledTimes(calls);
  expect(native.invoke.mock.calls.every(([command, args]) =>
    command === 'review_changes' && args.source === 'committed')).toBe(true);
});

it('expands only on demand and preserves Find, line numbers and the original export approval', async () => {
  enableContext(async () => response);
  await render();
  expect(contexts()).toEqual([]);
  expect(diffText()).not.toContain('hidden line');
  await click('button[aria-label="Find in changes"]');
  const input = container.querySelector<HTMLInputElement>('.review-find-bar input')!;
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, 'hidden line');
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
  expect(container.querySelector('[data-review-current]')).toBeNull();
  await click(contextButton);
  expect(contexts()).toEqual([['read_review_context', { reviewTicket, path: first.path }]]);
  expect(input.value).toBe('hidden line');
  expect(document.activeElement).toBe(input);
  expect(container.querySelector('[data-review-anchor="new:1"] [data-review-current]')?.textContent).toBe('hidden line');
  expect(container.querySelector('[data-review-anchor="new:5"] .diff-text')?.textContent).toBe('reviewed a.txt');
  expect(container.querySelector('[data-review-anchor="old:5"] .diff-text')?.textContent).toBe('prior');
  await click(fileExport);
  expect(approvals()).toEqual([['prepare_review_export', { reviewTicket, scope: { kind: 'file', path: first.path } }]]);
  expect(committed()).toEqual([['export_reviewed_patch', { saveTicket, path: destination }]]);
  expect(JSON.stringify(native.invoke.mock.calls)).not.toContain('hidden line');
  await click(contextButton);
  expect(diffText()).not.toContain('hidden line');
  expect(contexts()).toHaveLength(1);
  expect(JSON.stringify(localStorage)).not.toContain('hidden line');
});

it('keeps the original first Find result when an earlier unchanged row matches the same query', async () => {
  enableContext(async () => response);
  await render();
  await click('button[aria-label="Find in changes"]');
  const input = container.querySelector<HTMLInputElement>('.review-find-bar input')!;
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, 'reviewed');
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
  const active = () => container.querySelector('[data-review-current]')?.closest('[data-review-anchor]')
    ?.getAttribute('data-review-anchor');
  expect(active()).toBe('new:5');
  await click(contextButton);
  expect(active()).toBe('new:5');
  await click('.review-find-bar [aria-label="Previous match"]');
  expect(active()).toBe('new:2');
  await click('.review-find-bar [aria-label="Next match"]');
  expect(active()).toBe('new:5');
  await click(contextButton);
  expect(active()).toBe('new:5');
  expect(input.value).toBe('reviewed');
});

it.each(['cancel', 'reselect', 'collapse', 'close', 'refresh', 'project', 'chat', 'draft', 'selection'])(
  'discards late context after %s without reviving it on the same file',
  async (action) => {
    const pending = deferred<unknown>();
    enableContext(() => pending.promise);
    await render();
    await click(contextButton);
    expect(contexts()).toHaveLength(1);
    expect(container.querySelector(contextButton)?.textContent).toContain('Cancel');
    if (action === 'cancel') await click(contextButton);
    if (action === 'reselect') { await click('#review-file-1'); await click('#review-file-0'); }
    if (action === 'collapse') {
      await click('[data-testid="review-collapse-file"]');
      expect(container.querySelector(contextButton)).toBeNull();
      await click('[data-testid="review-collapse-file"]');
    }
    if (action === 'close') { await render({ open: false }); await render({ open: true }); }
    if (action === 'refresh') await render({ refreshKey: 1 });
    if (action === 'project') await render({ workspacePath: '/work/two' });
    if (action === 'chat') await render({ sessionId: 'other' });
    if (action === 'draft') await click('[data-review-comment-button="new:5"]');
    if (action === 'selection') {
      const range = document.createRange();
      range.selectNodeContents(container.querySelector('[data-review-anchor="new:5"] .diff-text')!);
      window.getSelection()!.removeAllRanges();
      window.getSelection()!.addRange(range);
      expect(window.getSelection()?.toString()).toBe('reviewed a.txt');
    }
    await act(async () => { pending.finish(response); });
    expect(contexts()).toHaveLength(1);
    expect(diffText()).not.toContain('hidden line');
    expect(container.querySelector(contextButton)?.getAttribute('aria-pressed')).toBe('false');
    if (action === 'selection') {
      expect(window.getSelection()?.toString()).toBe('reviewed a.txt');
      window.getSelection()!.removeAllRanges();
    }
    if (action === 'draft') {
      expect(container.querySelector('[data-review-comment-input]')).not.toBeNull();
      await click(contextButton);
      expect(contexts()).toHaveLength(1);
    }
  },
);

it('forgets visible context on collapse and reselection, with no automatic re-read', async () => {
  enableContext(async () => response);
  await render();
  for (const sequence of [
    ['#review-file-1', '#review-file-0'],
    ['[data-testid="review-collapse-file"]', '[data-testid="review-collapse-file"]'],
  ]) {
    const previous = contexts().length;
    await click(contextButton);
    expect(diffText()).toContain('hidden line');
    for (const selector of sequence) await click(selector);
    expect(diffText()).not.toContain('hidden line');
    expect(contexts()).toHaveLength(previous + 1);
  }
});

it('rejects incorrect context owners, unbounded bodies and unknown errors without displaying private data', async () => {
  const answers = [
    { ...response, review_ticket: saveTicket },
    { ...response, path: 'other.txt' },
    { ...response, diff: 'hidden line' },
    { ...response, diff: first.full + '🔎'.repeat(16400) + '\n' },
    { ...response, diff: first.full + ' \n'.repeat(4096) },
    { ...response, diff: first.full + 'a'.repeat(2001) + '\n' },
    { ...response, diff: first.full + '\0\n' },
    { ...response, diff: 1 },
    null,
  ];
  enableContext(async () => {
    if (answers.length) return answers.shift();
    throw new Error('/private/code.txt hidden line');
  });
  await render();
  const attempts = answers.length + 1;
  for (let i = 0; i < attempts; i++) {
    await click(contextButton);
    expect(container.querySelector('.review-layout-note')?.textContent).toMatch(/review changed|unavailable/);
    expect(container.textContent).not.toContain('hidden line');
    expect(container.textContent).not.toContain('/private');
  }
});

it('communicates when all context is visible without changing the loaded view', async () => {
  enableContext(async () => ({ ...response, diff: null }));
  await render();
  const expected = diffText();
  await click(contextButton);
  expect(container.querySelector('.review-layout-note')?.textContent).toBe('All lines are already shown.');
  expect(diffText()).toBe(expected);
  expect(container.querySelector(contextButton)?.getAttribute('aria-pressed')).toBe('false');
});

it('does not offer expansion on partial changes, hidden paths or renamed files', async () => {
  enableContext(async () => response, {
    files: [{ ...first, truncated: true }, { ...first, path: '.env' }, { ...first, path: 'b', old_path: 'old' }],
  });
  await render();
  for (let i = 0; i < 3; i++) {
    await click('#review-file-' + i);
    expect(container.querySelector(contextButton)).toBeNull();
  }
  expect(contexts()).toHaveLength(0);
});

it.each(['all', 'file'] as const)('keeps a pending %s export scoped to the original Review while filtering', async (kind) => {
  const pending = deferred<string>();
  native.save.mockReturnValueOnce(pending.promise);
  await render();
  const filter = container.querySelector<HTMLInputElement>('.review-path-filter input')!;
  const set = (value: string) => act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(filter, value);
    filter.dispatchEvent(new Event('input', { bubbles: true }));
  });
  set('b.txt');
  const scope = kind === 'all' ? { kind } : { kind, path: 'a.txt' };
  await click(kind === 'all' ? allExport : fileExport);
  await vi.waitFor(() => expect(native.save).toHaveBeenCalledTimes(1));
  set('nothing');
  expect(container.querySelector('.review-groups')?.textContent).toContain('No matching files');
  expect(container.querySelector<HTMLButtonElement>('[aria-label="Next changed file"]')?.disabled).toBe(true);
  expect(approvals()).toEqual([['prepare_review_export', { reviewTicket, scope }]]);
  await act(async () => pending.finish(destination));
  expect(committed()).toEqual([['export_reviewed_patch', { saveTicket, path: destination }]]);
  expect(native.invoke.mock.calls.filter(([name]) => name === 'review_changes')).toHaveLength(1);
});

it('shows line ending only paths but copies and exports complete original patches by exact scope', async () => {
  const first = 'diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-a\r\n+a\n';
  const second = 'diff --git a/b.txt b/b.txt\n--- a/b.txt\n+++ b/b.txt\n@@ -1,2 +1,2 @@\n-context\r\n-prior\r\n+context\n+reviewed b.txt\n';
  const copy = vi.spyOn(clipboard, 'copyToClipboard').mockResolvedValue(true);
  native.invoke.mockResolvedValueOnce({ ...source,
    files: [{ ...files[0], additions: 0, deletions: 0, diff: '' }, files[1]],
    totals: { ...source.totals, additions: 1, deletions: 1 },
    line_ending_patches: { 'a.txt': first, 'b.txt': second },
  });
  try {
    await render();
    expect(container.textContent).toContain('Only line endings changed.');
    expect(container.textContent).toContain('Review hides line ending changes');
    expect(container.querySelector(allExport)?.getAttribute('aria-describedby')).toBe('review-line-endings');
    await click('.review-copy-file-patch');
    expect(copy).toHaveBeenLastCalledWith(first, expect.any(Function), expect.any(HTMLElement), { exact: true });
    await click('[data-testid="review-copy-patch"]');
    expect(copy).toHaveBeenLastCalledWith(first + second, expect.any(Function), expect.any(HTMLElement), { exact: true });
    await click('.review-row[data-review-path="b.txt"]');
    expect(container.textContent).not.toContain('Only line endings changed.');
    expect(container.textContent).toContain('reviewed b.txt');
    await click('.review-copy-file-patch');
    expect(copy).toHaveBeenLastCalledWith(second, expect.any(Function), expect.any(HTMLElement), { exact: true });
    await click(fileExport);
    await vi.waitFor(() => expect(committed()).toHaveLength(1));
    expect(approvals()).toEqual([['prepare_review_export', { reviewTicket, scope: { kind: 'file', path: 'b.txt' } }]]);
    expect(committed()).toEqual([['export_reviewed_patch', { saveTicket, path: destination }]]);
    expect(JSON.stringify(localStorage)).not.toContain('diff --git');
  } finally { copy.mockRestore(); }
});

it.each([
  { omission: 'review limit', count: 2, truncated: true },
  { omission: 'missing path', count: 3, truncated: false },
])('identifies a partial patch after a $omission without relabeling a complete file', async ({ count, truncated }) => {
  const exact = 'diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-prior\r\n+reviewed a.txt\n';
  const copy = vi.spyOn(clipboard, 'copyToClipboard').mockResolvedValue(true);
  const receipts: string[] = [];
  const stop = subscribeToasts((_, text) => receipts.push(text));
  native.invoke.mockResolvedValueOnce({ ...source, line_ending_patches: { 'a.txt': exact },
    totals: { ...source.totals, files: count, truncated } });
  try {
    await render();
    const allCopy = '[data-testid="review-copy-patch"]';
    const fileCopy = '.review-copy-file-patch';
    for (const [selector, verb] of [[allCopy, 'Copy'], [allExport, 'Export']] as const) {
      const action = container.querySelector<HTMLButtonElement>(selector)!;
      expect(action.getAttribute('aria-label')).toBe(verb + ' partial patch');
      expect(action.title).toContain('partial patch from the loaded changes');
      expect(action.getAttribute('aria-describedby')).toBe('review-truncation review-line-endings');
    }
    expect(container.querySelector('#review-truncation')?.textContent).toContain('The patch covers only loaded changes.');
    await click(allCopy);
    expect(copy.mock.calls[0]?.[0]).toBe(exact + 'diff --git a/b.txt b/b.txt\n' + files[1]!.diff);
    native.invoke.mockResolvedValueOnce(saveTicket).mockResolvedValueOnce({ ...saved, files: 2 });
    await click(allExport);
    await click(fileCopy);
    expect(copy.mock.calls[1]?.[0]).toBe(exact);
    await click(fileExport);
    expect(approvals()).toEqual([
      ['prepare_review_export', { reviewTicket, scope: { kind: 'all' } }],
      ['prepare_review_export', { reviewTicket, scope: { kind: 'file', path: 'a.txt' } }],
    ]);
    expect(receipts).toEqual([
      'Partial patch copied.', 'Partial patch saved to review.patch.', 'Patch copied.', 'Patch saved to review.patch.',
    ]);
    await render({ refreshKey: 1 });
    expect(container.querySelector('#review-truncation')).toBeNull();
    expect(container.querySelector(allCopy)?.getAttribute('aria-label')).toBe('Copy patch');
    expect(container.querySelector(allExport)?.getAttribute('aria-describedby')).toBeNull();
  } finally {
    stop();
    copy.mockRestore();
  }
});

it('keeps an omitted exact patch unavailable while the smaller content diff stays readable', async () => {
  native.invoke.mockResolvedValueOnce({ ...source,
    files: [{ ...files[0], truncated: true }],
    line_ending_patches: { 'a.txt': '' },
    totals: { files: 1, additions: 1, deletions: 1, truncated: true },
  });
  await render();
  expect(container.textContent).toContain('Copy and export skip this file');
  expect(container.textContent).toContain('reviewed a.txt');
  for (const selector of [allExport, fileExport, '.review-copy-file-patch', '[data-testid="review-copy-patch"]']) {
    expect(container.querySelector<HTMLButtonElement>(selector)?.disabled).toBe(true);
  }
  expect(approvals()).toEqual([]);
});
