// @vitest-environment jsdom
// T92 DOM tests for Review diff polish:
//   * Shiki tokens render for add/context/removed lines while `.diff-text`
//     textContent, comment anchors, gutter buttons and T49 selection quoting
//     stay exact;
//   * untrusted diff text (`<script>`, `onerror`, `&`) never becomes HTML;
//   * dark → light re-highlights token colours in place;
//   * per-file + all-files collapse/expand (aria-expanded, status/path/counts/
//     comment count, hidden threads/unmounted controls, state reset, refresh);
//   * Copy patch / Copy file patch clipboard payload + toast + disabled states;
//   * Export patch save dialog → export_review_patch command payload → toast,
//     cancel silence, error toast, busy state, selected-file/branch/base args;
//   * large-diff and unknown-language plain fallbacks.
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { ReviewPanel, type ReviewPanelProps } from '../components/ReviewPanel';
import type { ReviewFile, ReviewPatchExport, SessionReview } from '../contract';
import { effectiveKeymap } from '../lib/keymap';
import { APPEARANCE_CHANGE_EVENT } from '../lib/preferences';
import { REVIEW_LAYOUT_KEY, REVIEW_WRAP_KEY } from '../lib/reviewLayout';
import { subscribeToasts, type ToastKind } from '../lib/toastBus';

vi.mock('../contract', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../contract')>();
  return {
    ...actual,
    reviewChanges: vi.fn(),
    exportReviewPatch: vi.fn(),
    pickReviewPatchPath: vi.fn(),
  };
});
vi.mock('../lib/clipboard', () => ({ copyToClipboard: vi.fn() }));

import {
  exportReviewPatch,
  pickReviewPatchPath,
  reviewChanges,
} from '../contract';
import { copyToClipboard } from '../lib/clipboard';
import { ensureHighlighter } from '../lib/highlight';
import {
  addReviewComment,
  saveReviewComments,
  type ReviewAnchorLine,
} from '../lib/reviewComments';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const SESSION_ID = '11111111-1111-4111-8111-111111111111';
const WORKSPACE = '/repo/alpha';
const APP_PATH = 'src/app.ts';
const UTIL_PATH = 'src/util.ts';
const BINARY_PATH = 'assets/logo.png';

const APP_DIFF = [
  'diff --git a/src/app.ts b/src/app.ts',
  'index 1111111..2222222 100644',
  '--- a/src/app.ts',
  '+++ b/src/app.ts',
  '@@ -1,4 +1,5 @@',
  ' export function greet(name: string) {',
  '-  return "hi " + name;',
  '+  const prefix = "hello";',
  '+  return `${prefix} ${name}`;',
  ' }',
  ' export const done = true;',
  '',
].join('\n');
const APP_LINES = [
  'export function greet(name: string) {',
  '  return "hi " + name;',
  '  const prefix = "hello";',
  '  return `${prefix} ${name}`;',
  '}',
  'export const done = true;',
];
const UTIL_DIFF = [
  'diff --git a/src/util.ts b/src/util.ts',
  'new file mode 100644',
  'index 0000000..3333333',
  '--- /dev/null',
  '+++ b/src/util.ts',
  '@@ -0,0 +1,2 @@',
  '+export const util = (x: number) => x + 1;',
  '+export const label = "util";',
  '',
].join('\n');
const BINARY_PATCH =
  'diff --git a/assets/logo.png b/assets/logo.png\nBinary files /dev/null and b/assets/logo.png differ\n';

function reviewFile(
  path: string,
  status: ReviewFile['status'],
  diff: string,
  additions: number,
  deletions: number,
  overrides: Partial<ReviewFile> = {},
): ReviewFile {
  return {
    path,
    status,
    additions,
    deletions,
    diff,
    binary: false,
    truncated: false,
    ...overrides,
  };
}

const APP_FILE = reviewFile(APP_PATH, 'modified', APP_DIFF, 2, 1);
const UTIL_FILE = reviewFile(UTIL_PATH, 'added', UTIL_DIFF, 2, 0);
const BINARY_FILE = reviewFile(BINARY_PATH, 'added', '', 0, 0, { binary: true });
const FILES: ReviewFile[] = [APP_FILE, UTIL_FILE];

function makeReview(
  files: ReviewFile[] = FILES,
  overrides: Partial<SessionReview> = {},
): SessionReview {
  return {
    session_id: SESSION_ID,
    baseline: { snapshot_id: 'snap-1', created_at: 1_700_000_000_000, snapshots: 3 },
    files,
    totals: {
      files: files.length,
      additions: files.reduce((sum, file) => sum + file.additions, 0),
      deletions: files.reduce((sum, file) => sum + file.deletions, 0),
      truncated: false,
    },
    ...overrides,
  };
}

const REVIEW = makeReview();

let container: HTMLDivElement;
let root: Root;
let props: ReviewPanelProps;
let onClose: () => void;
let onQuote: (draft: unknown) => void;
let toasts: Array<{ kind: ToastKind; text: string }>;
let unsubscribeToasts: () => void;

beforeAll(async () => {
  const ok = await ensureHighlighter();
  expect(ok).toBe(true);
});

async function flush(times = 4): Promise<void> {
  for (let index = 0; index < times; index += 1) {
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
  }
}

async function renderPanel(overrides: Partial<ReviewPanelProps> = {}): Promise<void> {
  props = {
    open: true,
    sessionId: SESSION_ID,
    workspacePath: WORKSPACE,
    refreshKey: 0,
    onClose,
    onQuote,
    ...overrides,
  };
  act(() => {
    root.render(createElement(ReviewPanel, { ...props }));
  });
  await flush();
}

async function rerender(next: Partial<ReviewPanelProps>): Promise<void> {
  Object.assign(props, next);
  act(() => {
    root.render(createElement(ReviewPanel, { ...props }));
  });
  await flush();
}

function byTestId<T extends HTMLElement = HTMLButtonElement>(id: string): T {
  const node = container.querySelector<T>(`[data-testid="${id}"]`);
  if (node === null) throw new Error(`Missing test id ${id}`);
  return node;
}

function row(path: string): HTMLButtonElement {
  const node = container.querySelector<HTMLButtonElement>(`.review-row[data-review-path="${path}"]`);
  if (node === null) throw new Error(`Missing review row ${path}`);
  return node;
}

function lineButton(key: string): HTMLButtonElement {
  const node = container.querySelector<HTMLButtonElement>(`[data-review-comment-button="${key}"]`);
  if (node === null) throw new Error(`Missing line comment button ${key}`);
  return node;
}

function selectDiffLine(node: Element): void {
  const range = document.createRange();
  range.selectNodeContents(node);
  const selection = window.getSelection();
  if (selection === null) throw new Error('jsdom selection unavailable');
  selection.removeAllRanges();
  selection.addRange(range);
  act(() => {
    document.dispatchEvent(new Event('selectionchange'));
  });
}

function typeInto(input: HTMLTextAreaElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')?.set;
  if (setter === undefined) throw new Error('Missing textarea value setter');
  act(() => {
    setter.call(input, value);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
}

/** Add a comment through the real inline composer on a highlighted line. */
async function addComment(key: string, body: string): Promise<string> {
  act(() => lineButton(key).click());
  await flush();
  const input = container.querySelector<HTMLTextAreaElement>('[data-review-comment-input]');
  if (input === null) throw new Error('Missing comment composer');
  typeInto(input, body);
  act(() => {
    container.querySelector<HTMLButtonElement>('[data-review-comment-action="save-comment"]')?.click();
  });
  await flush();
  const thread = container.querySelector<HTMLElement>(`[data-review-comment-thread="${key}"]`);
  const card = thread?.querySelector<HTMLElement>('[data-review-comment-id]');
  if (card === null || card === undefined) throw new Error('Comment was not rendered');
  return card.getAttribute('data-review-comment-id') ?? '';
}

function diffTokens(): HTMLElement[] {
  return Array.from(container.querySelectorAll<HTMLElement>('.review-diff .diff-token'));
}

function diffTexts(): string[] {
  return Array.from(container.querySelectorAll('.review-diff .diff-text')).map(
    (node) => node.textContent ?? '',
  );
}

function exportResult(overrides: Partial<ReviewPatchExport> = {}): ReviewPatchExport {
  return {
    path: '/repo/alpha/review-session.patch',
    bytes: 123,
    files: 2,
    binary: 0,
    truncated: 0,
    skipped: 0,
    ...overrides,
  };
}

beforeEach(() => {
  localStorage.clear();
  document.documentElement.dataset.resolvedScheme = 'dark';
  document.documentElement.dataset.themePreset = 'default';
  vi.mocked(reviewChanges).mockReset();
  vi.mocked(reviewChanges).mockResolvedValue(REVIEW);
  vi.mocked(exportReviewPatch).mockReset();
  vi.mocked(pickReviewPatchPath).mockReset();
  vi.mocked(copyToClipboard).mockReset();
  vi.mocked(copyToClipboard).mockResolvedValue(true);
  toasts = [];
  unsubscribeToasts = subscribeToasts((kind, text) => {
    toasts.push({ kind, text });
  });
  onClose = vi.fn();
  onQuote = vi.fn();
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  unsubscribeToasts();
  act(() => root.unmount());
  container.remove();
  window.getSelection()?.removeAllRanges();
  localStorage.clear();
  document.documentElement.dataset.resolvedScheme = 'dark';
  document.documentElement.dataset.themePreset = 'default';
  vi.clearAllMocks();
});

describe('Review diff — Shiki highlighting with intact T49/T77 contracts', () => {
  it('renders token spans for add, context and removed lines while keeping exact raw text', async () => {
    await renderPanel();
    const view = container.querySelector<HTMLElement>('.review-diff-view');
    expect(view?.getAttribute('data-review-highlight')).toBe('shiki');
    expect(view?.getAttribute('data-review-language')).toBe('typescript');
    expect(view?.getAttribute('aria-label')).toBe('Unified diff');
    // Exact content: every `.diff-text` still equals the raw parsed line.
    expect(diffTexts()).toEqual(APP_LINES);
    const rows = Array.from(container.querySelectorAll<HTMLElement>('.review-diff .diff-line'));
    expect(rows).toHaveLength(6);
    // Token spans exist on all code rows, including removed ones.
    expect(diffTokens().length).toBeGreaterThan(12);
    expect(diffTokens().every((token) => (token.getAttribute('style') ?? '').includes('color'))).toBe(
      true,
    );
    for (const rowNode of rows) {
      expect(rowNode.querySelectorAll('.diff-token').length).toBeGreaterThan(0);
      expect(rowNode.querySelector('.diff-text')?.getAttribute('data-review-highlighted')).toBe(
        'true',
      );
    }
    // `.diff-view/.diff-line/.diff-ln/.diff-sign/.diff-text` DOM contract kept.
    expect(container.querySelector('.diff-view')).not.toBeNull();
    expect(rows[1]?.classList.contains('diff-line-remove')).toBe(true);
    expect(rows[2]?.classList.contains('diff-line-add')).toBe(true);
    expect(container.querySelectorAll('.diff-ln')).toHaveLength(12);
    expect(Array.from(container.querySelectorAll('.diff-sign')).map((node) => node.textContent)).toEqual([
      ' ',
      '-',
      '+',
      '+',
      ' ',
      ' ',
    ]);
    // Accessible code-row labels + unchanged comment buttons/anchors.
    expect(rows[0]?.getAttribute('aria-label')).toBe('Context line 1');
    expect(rows[1]?.getAttribute('aria-label')).toBe('Removed old line 2');
    expect(rows[2]?.getAttribute('aria-label')).toBe('Added line 2');
    expect(rows[2]?.getAttribute('role')).toBe('group');
    expect(rows[1]?.getAttribute('data-review-anchor')).toBe('old:2');
    expect(rows[2]?.getAttribute('data-review-anchor')).toBe('new:2');
    expect(container.querySelectorAll('[data-review-comment-button]')).toHaveLength(6);
    expect(lineButton('new:3').getAttribute('aria-label')).toBe('Comment on line 3');
  });

  it('keeps T77 comment add/thread anchoring and T49 selection quoting on highlighted lines', async () => {
    await renderPanel();
    const id = await addComment('new:3', 'why the template string?');
    expect(id.length).toBeGreaterThan(0);
    expect(container.querySelectorAll('.review-comment')).toHaveLength(1);
    const thread = container.querySelector<HTMLElement>('[data-review-comment-thread="new:3"]');
    expect(thread?.querySelector('.review-comment-body')?.textContent).toBe('why the template string?');
    expect(container.querySelector('.review-comment-loc')?.textContent).toBe('src/app.ts:3');
    // Gutter marker count and file-row count remain tied to the real anchor.
    expect(lineButton('new:3').getAttribute('aria-label')).toBe('Comment on line 3 — 1 comment');
    expect(
      row(APP_PATH).querySelector('[data-review-file-comment-count]')?.getAttribute(
        'data-review-file-comment-count',
      ),
    ).toBe('1');
    // The comment thread card is not highlighted and never leaks into a quote.
    const threadText = thread?.querySelector<HTMLElement>('.review-comment-body');
    if (threadText !== null && threadText !== undefined) selectDiffLine(threadText);
    expect(byTestId('review-quote-action').disabled).toBe(true);
    window.getSelection()?.removeAllRanges();
    act(() => {
      document.dispatchEvent(new Event('selectionchange'));
    });
    // Selecting a highlighted line still captures its exact raw text.
    const templateLine = Array.from(container.querySelectorAll('.review-diff .diff-text')).find(
      (node) => node.textContent === '  return `${prefix} ${name}`;',
    );
    if (templateLine === null || templateLine === undefined) {
      throw new Error('Missing highlighted template line');
    }
    expect(templateLine.querySelector('.diff-token')).not.toBeNull();
    selectDiffLine(templateLine);
    expect(byTestId('review-quote-action').disabled).toBe(false);
    act(() => byTestId('review-quote-action').click());
    expect(onQuote).toHaveBeenCalledWith({
      role: 'review',
      text: '  return `${prefix} ${name}`;',
      turnId: '',
      messageId: null,
      detail: 'src/app.ts:3 (new)',
    });
  });

  it('never injects untrusted diff HTML (script, img/onerror and & stay text)', async () => {
    const xssDiff = [
      '--- a/src/xss.ts',
      '+++ b/src/xss.ts',
      '@@ -1,2 +1,3 @@',
      ' const safe = "&amp;";',
      '+const evil = "<script>window.__xss = 1;</script>";',
      '+const img = \'<img src=x onerror="window.__xss = 2">\';',
      ' export default evil;',
      '',
    ].join('\n');
    vi.mocked(reviewChanges).mockResolvedValue(
      makeReview([reviewFile('src/xss.ts', 'modified', xssDiff, 2, 0)]),
    );
    await renderPanel();
    expect(
      container.querySelector('.review-diff-view')?.getAttribute('data-review-highlight'),
    ).toBe('shiki');
    expect(diffTokens().length).toBeGreaterThan(0);
    expect(container.querySelector('.review-diff-view script')).toBeNull();
    expect(container.querySelector('.review-diff-view img')).toBeNull();
    expect(
      Array.from(container.querySelectorAll('.review-diff-view *')).some((element) =>
        element.hasAttribute('onerror'),
      ),
    ).toBe(false);
    expect((window as unknown as { __xss?: number }).__xss).toBeUndefined();
    expect(diffTexts()).toEqual([
      'const safe = "&amp;";',
      'const evil = "<script>window.__xss = 1;</script>";',
      'const img = \'<img src=x onerror="window.__xss = 2">\';',
      'export default evil;',
    ]);
    const html = container.querySelector('.review-diff-view')?.innerHTML ?? '';
    expect(html).toContain('&lt;script&gt;');
    expect(html).toContain('onerror=');
    expect(html).not.toContain('<script>');
    // The gutter/comment contract still works on the untrusted line.
    expect(lineButton('new:2').getAttribute('aria-label')).toBe('Comment on line 2');
  });

  it('re-highlights token colours in place when the scheme switches dark → light', async () => {
    await renderPanel();
    const keyword = (): HTMLElement | undefined =>
      diffTokens().find((token) => token.textContent === 'const');
    expect(keyword()).toBeDefined();
    const darkColor = keyword()?.style.color ?? '';
    expect(darkColor).not.toBe('');
    document.documentElement.dataset.resolvedScheme = 'light';
    act(() => {
      window.dispatchEvent(new Event(APPEARANCE_CHANGE_EVENT));
    });
    await flush();
    const lightColor = keyword()?.style.color ?? '';
    expect(lightColor).not.toBe('');
    expect(lightColor).not.toBe(darkColor);
    expect(diffTexts()).toEqual(APP_LINES);
    // Same rows (stable keys) — only token colours changed.
    expect(container.querySelectorAll('.review-diff .diff-line')).toHaveLength(6);
    expect(lineButton('new:2').getAttribute('aria-label')).toBe('Comment on line 2');
  });

  it('keeps large diffs and unknown-language files plain (no token spans)', async () => {
    const bigLines = Array.from(
      { length: 501 },
      (_, index) => `+const n${index} = ${index};`,
    );
    const bigDiff = [
      '--- a/src/big.ts',
      '+++ b/src/big.ts',
      '@@ -0,0 +1,501 @@',
      ...bigLines,
      '',
    ].join('\n');
    const unknownDiff = [
      '--- a/notes.txt',
      '+++ b/notes.txt',
      '@@ -1 +1 @@',
      '-old',
      '+new',
      '',
    ].join('\n');
    vi.mocked(reviewChanges).mockResolvedValue(
      makeReview([
        reviewFile('src/big.ts', 'added', bigDiff, 501, 0),
        reviewFile('notes.txt', 'modified', unknownDiff, 1, 1),
      ]),
    );
    await renderPanel();
    // Modified files render before Added ones: select the big added file first.
    act(() => row('src/big.ts').click());
    await flush();
    const bigView = container.querySelector<HTMLElement>('.review-diff-view');
    expect(bigView?.getAttribute('data-review-highlight')).toBe('too-many-changed-lines');
    expect(bigView?.querySelectorAll('.diff-token')).toHaveLength(0);
    expect(bigView?.querySelector('.diff-text')?.textContent).toBe('const n0 = 0;');
    act(() => row('notes.txt').click());
    await flush();
    const unknownView = container.querySelector<HTMLElement>('.review-diff-view');
    expect(unknownView?.getAttribute('data-review-highlight')).toBe('unknown-language');
    expect(unknownView?.querySelectorAll('.diff-token')).toHaveLength(0);
    expect(unknownView?.querySelector('.diff-text')?.textContent).toBe('old');
    // Plain fallback still keeps gutter comment buttons/anchors.
    expect(container.querySelectorAll('[data-review-comment-button]')).toHaveLength(2);
  });
});

describe('Review diff — per-file and all-files collapse / expand', () => {
  it('collapses with status/path/counts/comment count, hides threads and resets on close/source switch', async () => {
    await renderPanel();
    await addComment('new:3', 'keep me');
    const collapse = (): HTMLButtonElement => byTestId('review-collapse-file');
    expect(collapse().tagName).toBe('BUTTON');
    expect(collapse().tabIndex).toBe(0);
    expect(collapse().getAttribute('aria-label')).toBe('Collapse file');
    expect(collapse().getAttribute('aria-expanded')).toBe('true');
    expect(collapse().getAttribute('aria-controls')).toBe('review-diff-body');
    // Header already carries status + path + counts + comment total.
    let head = container.querySelector<HTMLElement>('.review-diff-head');
    expect(head?.getAttribute('data-review-file-status')).toBe('modified');
    expect(head?.getAttribute('data-review-collapsed')).toBe('false');
    expect(head?.querySelector('.review-mark')?.textContent).toBe('M');
    expect(head?.querySelector('.review-diff-path')?.textContent).toBe(APP_PATH);
    expect(head?.querySelector('.diff-stat-add')?.textContent).toBe('+2');
    expect(head?.querySelector('.diff-stat-del')?.textContent).toBe('−1');
    expect(
      head?.querySelector('[data-review-diff-comment-total]')?.getAttribute(
        'data-review-diff-comment-total',
      ),
    ).toBe('1');
    // Collapse the selected file.
    act(() => collapse().click());
    await flush();
    expect(collapse().getAttribute('aria-label')).toBe('Expand file');
    expect(collapse().getAttribute('aria-expanded')).toBe('false');
    expect(container.querySelector('.review-diff-view')).toBeNull();
    expect(container.querySelector('.review-collapsed')?.textContent).toContain('Diff collapsed');
    expect(container.querySelector('.review-collapsed')?.textContent).toContain('+2 −1');
    expect(container.querySelector('.review-collapsed')?.textContent).toContain('1 comment on this file');
    head = container.querySelector<HTMLElement>('.review-diff-head');
    expect(head?.getAttribute('data-review-collapsed')).toBe('true');
    // Hidden comments/gutters are unmounted → out of the tab order, counts kept.
    expect(container.querySelectorAll('.review-diff .diff-line')).toHaveLength(0);
    expect(container.querySelectorAll('[data-review-comment-button]')).toHaveLength(0);
    expect(container.querySelector('[data-review-comment-thread]')).toBeNull();
    expect(
      row(APP_PATH).querySelector('[data-review-file-comment-count]')?.getAttribute(
        'data-review-file-comment-count',
      ),
    ).toBe('1');
    expect(
      head?.querySelector('[data-review-diff-comment-total]')?.getAttribute(
        'data-review-diff-comment-total',
      ),
    ).toBe('1');
    // Expand the same file → diff + comment thread come back intact.
    act(() => collapse().click());
    await flush();
    expect(container.querySelector('.review-diff-view')).not.toBeNull();
    expect(container.querySelector('[data-review-comment-thread="new:3"]')?.textContent).toContain(
      'keep me',
    );
    expect(collapse().getAttribute('aria-expanded')).toBe('true');
    // Collapse all files → the selected diff hides; selecting another collapsed
    // file shows its own collapsed summary; the compact control flips label.
    const all = (): HTMLButtonElement => byTestId('review-collapse-all');
    expect(all().getAttribute('aria-label')).toBe('Collapse all files');
    act(() => all().click());
    await flush();
    expect(all().getAttribute('aria-label')).toBe('Expand all files');
    expect(container.querySelector('.review-diff-view')).toBeNull();
    act(() => row(UTIL_PATH).click());
    await flush();
    expect(container.querySelector('.review-diff-path')?.textContent).toBe(UTIL_PATH);
    expect(byTestId('review-collapse-file').getAttribute('aria-label')).toBe('Expand file');
    expect(container.querySelector('.review-collapsed')).not.toBeNull();
    expect(container.querySelector('.review-diff-view')).toBeNull();
    // Collapse-all is a toggle: pressing it again expands every file.
    act(() => all().click());
    await flush();
    expect(all().getAttribute('aria-label')).toBe('Collapse all files');
    expect(container.querySelector('.review-diff-view')).not.toBeNull();
    expect(container.querySelector('.review-collapsed')).toBeNull();
    // Collapse state resets on close → reopen (not persisted).
    act(() => all().click());
    await flush();
    await rerender({ open: false });
    await rerender({ open: true });
    expect(container.querySelector('.review-collapsed')).toBeNull();
    expect(container.querySelector('.review-diff-view')).not.toBeNull();
    expect(byTestId('review-collapse-file').getAttribute('aria-expanded')).toBe('true');
    // ... and on a source switch.
    act(() => byTestId('review-collapse-file').click());
    await flush();
    expect(container.querySelector('.review-diff-view')).toBeNull();
    act(() =>
      container.querySelector<HTMLButtonElement>('[data-review-source="uncommitted"]')?.click(),
    );
    await flush();
    expect(container.querySelector('.review-collapsed')).toBeNull();
    expect(container.querySelector('.review-diff-view')).not.toBeNull();
    expect(byTestId('review-collapse-file').getAttribute('aria-label')).toBe('Collapse file');
  });

  it('keeps T77 detached (file-level) comments visible while inline threads are hidden', async () => {
    // A comment anchored to a line that is no longer in the diff shows in the
    // detached list regardless of the collapse state.
    const anchor: ReviewAnchorLine = {
      key: 'new:99',
      path: APP_PATH,
      oldPath: null,
      side: 'new',
      line: 99,
      text: 'vanished();',
      kind: 'context',
      hunkKey: '@@ -99 +99 @@',
    };
    const added = addReviewComment(
      [],
      {
        anchor,
        scope: { workspacePath: WORKSPACE, sessionId: SESSION_ID, source: 'session' },
        body: 'still relevant?',
      },
      { id: 'c-detached-1', now: 1_700_000_000_000 },
    );
    expect(added.ok).toBe(true);
    if (added.ok) expect(saveReviewComments(added.comments)).toBe(true);
    await renderPanel();
    expect(container.querySelector('[data-review-comments-detached]')?.textContent).toContain(
      'still relevant?',
    );
    act(() => byTestId('review-collapse-file').click());
    await flush();
    expect(container.querySelector('.review-diff-view')).toBeNull();
    // Detached comments are file-level: they stay accessible while collapsed.
    const detached = container.querySelector<HTMLElement>('[data-review-comments-detached]');
    expect(detached?.textContent).toContain('still relevant?');
    expect(detached?.querySelectorAll('button').length).toBeGreaterThan(0);
  });
});

describe('Review diff — Copy patch / Copy file patch', () => {
  it('copies the whole patch and the selected file patch with toast and exact payload', async () => {
    await renderPanel();
    const copyPatch = byTestId('review-copy-patch');
    expect(copyPatch.disabled).toBe(false);
    act(() => copyPatch.click());
    await flush();
    expect(copyToClipboard).toHaveBeenLastCalledWith(APP_DIFF + UTIL_DIFF, expect.any(Function), expect.any(HTMLElement), { exact: true });
    expect(toasts).toEqual([{ kind: 'success', text: 'Patch copied.' }]);
    // Per-file copy uses only the selected file's diff.
    const copyFile = byTestId('review-copy-file-patch');
    expect(copyFile.disabled).toBe(false);
    act(() => copyFile.click());
    await flush();
    expect(copyToClipboard).toHaveBeenLastCalledWith(APP_DIFF, expect.any(Function), expect.any(HTMLElement), { exact: true });
    expect(toasts).toEqual([
      { kind: 'success', text: 'Patch copied.' },
      { kind: 'success', text: 'Patch copied.' },
    ]);
    // Selecting the other file updates the per-file payload.
    act(() => row(UTIL_PATH).click());
    await flush();
    act(() => byTestId('review-copy-file-patch').click());
    await flush();
    expect(copyToClipboard).toHaveBeenLastCalledWith(UTIL_DIFF, expect.any(Function), expect.any(HTMLElement), { exact: true });
    // A failed clipboard write shows an honest error and never claims success.
    vi.mocked(copyToClipboard).mockResolvedValueOnce(false);
    act(() => byTestId('review-copy-patch').click());
    await flush();
    expect(toasts[toasts.length - 1]).toEqual({
      kind: 'error',
      text: 'Couldn’t copy the patch.',
    });
  });

  it('copies binary markers with an honest warning and disables copy when empty', async () => {
    vi.mocked(reviewChanges).mockResolvedValue(makeReview([BINARY_FILE]));
    await renderPanel();
    expect(container.querySelector('.review-binary')?.textContent).toContain('Binary file');
    expect(byTestId('review-copy-patch').disabled).toBe(false);
    act(() => byTestId('review-copy-patch').click());
    await flush();
    expect(copyToClipboard).toHaveBeenLastCalledWith(BINARY_PATCH, expect.any(Function), expect.any(HTMLElement), { exact: true });
    expect(toasts[toasts.length - 1]).toEqual({
      kind: 'success',
      text: 'Patch copied (1 binary file marked).',
    });
    act(() => byTestId('review-copy-file-patch').click());
    await flush();
    expect(copyToClipboard).toHaveBeenLastCalledWith(BINARY_PATCH, expect.any(Function), expect.any(HTMLElement), { exact: true });

    // Empty review → nothing to copy or export.
    act(() => root.unmount());
    root = createRoot(container);
    vi.mocked(reviewChanges).mockResolvedValue(makeReview([]));
    vi.mocked(copyToClipboard).mockClear();
    toasts.length = 0;
    await renderPanel();
    expect(container.querySelector('[data-review-empty]')).not.toBeNull();
    expect(byTestId('review-copy-patch').disabled).toBe(true);
    expect(byTestId('review-export-patch').disabled).toBe(true);
    expect(container.querySelector('[data-testid="review-copy-file-patch"]')).toBeNull();
    expect(container.querySelector('[data-testid="review-export-file-patch"]')).toBeNull();
    act(() => byTestId('review-copy-patch').click());
    await flush();
    expect(copyToClipboard).not.toHaveBeenCalled();
    expect(toasts).toHaveLength(0);
  });
});

describe('Review diff — Export patch (save dialog → host command → toast)', () => {
  it('exports the whole review and the selected file with the exact command payload', async () => {
    vi.mocked(pickReviewPatchPath).mockResolvedValue('/repo/alpha/review-session.patch');
    vi.mocked(exportReviewPatch).mockResolvedValue(exportResult());
    await renderPanel();
    act(() => byTestId('review-export-patch').click());
    await flush();
    expect(pickReviewPatchPath).toHaveBeenCalledWith('/repo/alpha/review-session.patch');
    expect(exportReviewPatch).toHaveBeenCalledWith('/repo/alpha/review-session.patch', {
      source: 'session',
      base: null,
      sessionId: SESSION_ID,
      file: null,
    });
    expect(toasts).toEqual([{ kind: 'success', text: 'Patch saved to review-session.patch.' }]);

    vi.mocked(pickReviewPatchPath).mockResolvedValue('/repo/alpha/review-app.ts.patch');
    vi.mocked(exportReviewPatch).mockResolvedValue(
      exportResult({ path: '/repo/alpha/review-app.ts.patch', files: 1 }),
    );
    act(() => byTestId('review-export-file-patch').click());
    await flush();
    expect(pickReviewPatchPath).toHaveBeenLastCalledWith('/repo/alpha/review-app.ts.patch');
    expect(exportReviewPatch).toHaveBeenLastCalledWith('/repo/alpha/review-app.ts.patch', {
      source: 'session',
      base: null,
      sessionId: SESSION_ID,
      file: APP_PATH,
    });
    expect(toasts[toasts.length - 1]).toEqual({
      kind: 'success',
      text: 'Patch saved to review-app.ts.patch.',
    });
  });

  it('passes the chosen Branch source + explicit base and shows warning counts', async () => {
    const branchReview = makeReview(FILES, {
      source: 'branch',
      base: 'main',
      bases: ['main', 'release'],
      is_git: true,
      label: 'vs main',
    });
    vi.mocked(reviewChanges).mockImplementation((source = 'session') =>
      Promise.resolve(source === 'branch' ? branchReview : REVIEW),
    );
    vi.mocked(pickReviewPatchPath).mockResolvedValue('/repo/alpha/review-branch.patch');
    vi.mocked(exportReviewPatch).mockResolvedValue(
      exportResult({
        path: '/repo/alpha/review-branch.patch',
        binary: 2,
        truncated: 1,
        skipped: 1,
      }),
    );
    await renderPanel();
    act(() =>
      container.querySelector<HTMLButtonElement>('[data-review-source="branch"]')?.click(),
    );
    await flush();
    // Choose an explicit base (default auto base is `main`).
    const select = container.querySelector<HTMLSelectElement>('[data-testid="review-base-select"]');
    if (select === null) throw new Error('Missing base select');
    act(() => {
      select.value = 'release';
      select.dispatchEvent(new Event('change', { bubbles: true }));
    });
    await flush();
    act(() => byTestId('review-export-patch').click());
    await flush();
    expect(pickReviewPatchPath).toHaveBeenCalledWith('/repo/alpha/review-branch.patch');
    expect(exportReviewPatch).toHaveBeenCalledWith('/repo/alpha/review-branch.patch', {
      source: 'branch',
      base: 'release',
      sessionId: SESSION_ID,
      file: null,
    });
    expect(toasts[toasts.length - 1]).toEqual({
      kind: 'success',
      text: 'Patch saved to review-branch.patch (2 binary files marked, 1 truncated, 1 skipped).',
    });
  });

  it('treats dialog cancel as a silent no-op and surfaces host errors without losing the review', async () => {
    vi.mocked(pickReviewPatchPath).mockResolvedValueOnce(null);
    await renderPanel();
    act(() => byTestId('review-export-patch').click());
    await flush();
    expect(pickReviewPatchPath).toHaveBeenCalledWith('/repo/alpha/review-session.patch');
    expect(exportReviewPatch).not.toHaveBeenCalled();
    expect(toasts).toHaveLength(0);
    expect(byTestId('review-export-patch').disabled).toBe(false);

    // Host failure → clean error toast; nothing claims a save; state recovers.
    vi.mocked(pickReviewPatchPath).mockResolvedValueOnce('/repo/alpha/review-session.patch');
    vi.mocked(exportReviewPatch).mockRejectedValueOnce('The folder /nope does not exist.');
    act(() => byTestId('review-export-patch').click());
    await flush();
    expect(toasts[toasts.length - 1]).toEqual({
      kind: 'error',
      text: 'Could not export the patch: The folder /nope does not exist.',
    });
    expect(byTestId('review-export-patch').disabled).toBe(false);
    expect(container.querySelector('.review-diff-view')).not.toBeNull();
    // A dialog failure (plugin rejected) is also a clean toast.
    vi.mocked(pickReviewPatchPath).mockRejectedValueOnce('dialog unavailable');
    act(() => byTestId('review-export-file-patch').click());
    await flush();
    expect(toasts[toasts.length - 1]).toEqual({
      kind: 'error',
      text: 'Could not export the patch: dialog unavailable',
    });
  });

  it('disables export while a save is in flight and ignores repeat clicks', async () => {
    let resolveExport: ((value: ReviewPatchExport) => void) | null = null;
    const pending = new Promise<ReviewPatchExport>((resolve) => {
      resolveExport = resolve;
    });
    vi.mocked(pickReviewPatchPath).mockResolvedValue('/repo/alpha/review-session.patch');
    vi.mocked(exportReviewPatch).mockReturnValueOnce(pending);
    await renderPanel();
    act(() => byTestId('review-export-patch').click());
    await flush();
    const button = byTestId('review-export-patch');
    expect(button.disabled).toBe(true);
    expect(button.getAttribute('aria-busy')).toBe('true');
    expect(byTestId('review-export-file-patch').disabled).toBe(true);
    // A programmatic repeat click is ignored while the first export is busy.
    act(() => button.click());
    await flush();
    expect(exportReviewPatch).toHaveBeenCalledTimes(1);
    await act(async () => {
      resolveExport?.(exportResult());
      await pending;
    });
    await flush();
    expect(byTestId('review-export-patch').disabled).toBe(false);
    expect(byTestId('review-export-patch').getAttribute('aria-busy')).toBe('false');
    expect(toasts[toasts.length - 1]).toEqual({
      kind: 'success',
      text: 'Patch saved to review-session.patch.',
    });
  });

  it('uses the selected file for per-file export and warns on binary markers', async () => {
    vi.mocked(reviewChanges).mockResolvedValue(makeReview([APP_FILE, BINARY_FILE]));
    vi.mocked(pickReviewPatchPath).mockResolvedValue('/repo/alpha/review-logo.png.patch');
    vi.mocked(exportReviewPatch).mockResolvedValue(
      exportResult({ path: '/repo/alpha/review-logo.png.patch', files: 1, binary: 1 }),
    );
    await renderPanel();
    act(() => row(BINARY_PATH).click());
    await flush();
    expect(container.querySelector('.review-binary')?.textContent).toContain('Binary file');
    expect(byTestId('review-copy-file-patch').disabled).toBe(false);
    act(() => byTestId('review-export-file-patch').click());
    await flush();
    expect(pickReviewPatchPath).toHaveBeenCalledWith('/repo/alpha/review-logo.png.patch');
    expect(exportReviewPatch).toHaveBeenCalledWith('/repo/alpha/review-logo.png.patch', {
      source: 'session',
      base: null,
      sessionId: SESSION_ID,
      file: BINARY_PATH,
    });
    expect(toasts[toasts.length - 1]).toEqual({
      kind: 'success',
      text: 'Patch saved to review-logo.png.patch (1 binary file marked).',
    });
  });
});

describe('Find in changes', () => {
  const panel = () => container.querySelector<HTMLElement>('.review-panel')!;
  const field = () => container.querySelector<HTMLInputElement>('.review-find-bar input')!;
  const trigger = () => container.querySelector<HTMLButtonElement>('button[aria-label="Find in changes"]')!;
  const status = () => container.querySelector('.review-find-bar [role="status"]')!.textContent;
  const current = () => Array.from(container.querySelectorAll('[data-review-anchor] [data-review-current]'))
    .map((node) => node.textContent).join('');
  function key(target: Element, value: string, init: KeyboardEventInit = {}) {
    const event = new KeyboardEvent('keydown', { key: value, bubbles: true, cancelable: true, ...init });
    act(() => { target.dispatchEvent(event); });
    return event.defaultPrevented;
  }
  function search(value: string) {
    act(() => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field(), value);
      field().dispatchEvent(new Event('input', { bubbles: true }));
    });
  }

  it('wraps across changed files and sides, expanding the match and restoring focus before Esc closes Review', async () => {
    await renderPanel({ keymap: effectiveKeymap({}, false) });
    act(() => byTestId('review-collapse-all').click());
    panel().focus();
    expect(key(panel(), 'f', { ctrlKey: true })).toBe(true);
    expect(document.activeElement).toBe(field());
    expect(trigger().getAttribute('aria-expanded')).toBe('true');
    search('return');
    expect(status()).toBe('1 of 2, src/app.ts · Before line 2');
    expect(current()).toBe('return');
    expect(key(field(), 'Enter', { isComposing: true })).toBe(false);
    expect(status()).toContain('1 of 2');
    expect(key(field(), 'Enter')).toBe(true);
    expect(status()).toBe('2 of 2, src/app.ts · After line 3');
    search('export');
    expect(status()).toBe('1 of 4, src/app.ts · After line 1');
    expect(key(field(), 'Enter', { shiftKey: true })).toBe(true);
    expect(status()).toBe('4 of 4, src/util.ts · After line 2');
    expect(row(UTIL_PATH).getAttribute('aria-selected')).toBe('true');
    expect(byTestId('review-collapse-file').getAttribute('aria-expanded')).toBe('true');
    expect(key(field(), 'g', { ctrlKey: true })).toBe(true);
    expect(status()).toContain('1 of 4');
    expect(key(field(), 'F3', { shiftKey: true })).toBe(true);
    expect(status()).toContain('4 of 4');
    expect(key(field(), 'f', { ctrlKey: true })).toBe(true);
    expect(field().selectionStart).toBe(0);
    expect(field().selectionEnd).toBe(6);
    expect(key(field(), 'Escape')).toBe(true);
    expect(field()).toBeNull();
    expect(current()).toBe('');
    expect(document.activeElement).toBe(panel());
    expect(onClose).not.toHaveBeenCalled();
    expect(key(panel(), 'Escape')).toBe(true);
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(reviewChanges).toHaveBeenCalledTimes(1);
  });

  it('retains Shiki and changed-word markup, literal text, quotes and both patch payloads', async () => {
    const file = reviewFile('src/value.ts', 'modified', [
      '--- a/src/value.ts', '+++ b/src/value.ts', '@@ -1 +1 @@',
      '-const count = 1;', '+const count = 2;', '',
    ].join('\n'), 1, 1);
    vi.mocked(reviewChanges).mockResolvedValue(makeReview([file, UTIL_FILE]));
    await renderPanel();
    act(() => trigger().click());
    search('COUNT = 2');
    expect(current()).toBe('count = 2');
    expect(container.querySelector('.diff-token.diff-word-add [data-review-current]')?.textContent).toBe('2');
    expect(diffTexts()).toEqual(['const count = 1;', 'const count = 2;']);
    selectDiffLine(container.querySelector('[data-review-anchor="new:1"] .diff-text')!);
    act(() => byTestId('review-quote-action').click());
    expect(onQuote).toHaveBeenCalledWith(expect.objectContaining({ text: 'const count = 2;', detail: 'src/value.ts:1 (new)' }));
    act(() => byTestId('review-copy-file-patch').click());
    await flush();
    const patch = 'diff --git a/src/value.ts b/src/value.ts\n' + file.diff;
    expect(copyToClipboard).toHaveBeenLastCalledWith(patch, expect.any(Function), expect.any(HTMLElement), { exact: true });
    act(() => byTestId('review-copy-patch').click());
    await flush();
    expect(copyToClipboard).toHaveBeenLastCalledWith(patch + UTIL_DIFF, expect.any(Function), expect.any(HTMLElement), { exact: true });
    search('@@');
    expect(status()).toBe('No matches');
    expect(current()).toBe('');
    expect(container.querySelector<HTMLButtonElement>('.review-find-bar [aria-label="Next match"]')?.disabled).toBe(true);
  });

  it('uses configured Find and preserves comment drafts and pending deletion without searching comments', async () => {
    await renderPanel({ keymap: effectiveKeymap({ findInSession: ['Mod+Alt+F'] }, true) });
    await addComment('new:1', 'private wording');
    expect(key(panel(), 'f', { metaKey: true })).toBe(false);
    expect(key(panel(), 'f', { metaKey: true, altKey: true })).toBe(true);
    search('private wording');
    expect(status()).toBe('No matches');
    act(() => lineButton('new:2').click());
    const input = container.querySelector<HTMLTextAreaElement>('[data-review-comment-input]')!;
    typeInto(input, 'unsaved draft');
    expect(field()).toBeNull();
    expect(trigger().disabled).toBe(true);
    expect(key(input, 'f', { metaKey: true, altKey: true })).toBe(false);
    expect(input.value).toBe('unsaved draft');
    expect(document.activeElement).toBe(input);
    act(() => container.querySelector<HTMLButtonElement>('[data-review-comment-action="cancel-composer"]')!.click());
    act(() => container.querySelector<HTMLButtonElement>('[data-review-comment-action="delete"]')!.click());
    expect(trigger().disabled).toBe(true);
    expect(key(panel(), 'f', { metaKey: true, altKey: true })).toBe(false);
    expect(container.querySelector('[data-review-comment-action="cancel-delete"]')).not.toBeNull();
  });

  it('retires queries and highlights immediately on owner changes, stale responses, and manual file choice', async () => {
    await renderPanel();
    act(() => trigger().click());
    search('return');
    act(() => row(UTIL_PATH).click());
    expect(field()).toBeNull();
    act(() => trigger().click());
    search('export');
    let finish!: (value: SessionReview) => void;
    vi.mocked(reviewChanges).mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
    await rerender({ workspacePath: '/different', sessionId: 'second' });
    expect(field()).toBeNull();
    expect(current()).toBe('');
    expect(trigger().disabled).toBe(true);
    await rerender({ workspacePath: WORKSPACE, sessionId: SESSION_ID });
    finish(makeReview([BINARY_FILE], { session_id: 'second' }));
    await flush();
    act(() => trigger().click());
    expect(field().value).toBe('');
    search('return');
    expect(current()).toBe('return');
    await rerender({ open: false });
    expect(field()).toBeNull();
    expect(current()).toBe('');
    await rerender({ open: true });
    act(() => trigger().click());
    expect(field().value).toBe('');
    search('hello');
    act(() => container.querySelector<HTMLButtonElement>('[data-review-source="uncommitted"]')!.click());
    await flush();
    expect(field()).toBeNull();
    expect(current()).toBe('');
    expect(onClose).not.toHaveBeenCalled();
  });
});

describe('Wrap diff lines', () => {
  const wrap = () => container.querySelector<HTMLButtonElement>('button[aria-label="Wrap diff lines"]')!;
  const body = () => container.querySelector<HTMLElement>('#review-diff-body')!;
  const toggle = () => act(() => wrap().click());
  function mouseDown() {
    const event = new MouseEvent('mousedown', { button: 0, bubbles: true, cancelable: true });
    act(() => { wrap().dispatchEvent(event); });
    return event.defaultPrevented;
  }

  it('changes presentation only, retaining tokens, the exact selection, quote and patch bytes', async () => {
    await renderPanel();
    expect(wrap().getAttribute('aria-pressed')).toBe('false');
    expect(body().dataset.reviewWrap).toBe('false');
    const line = container.querySelector('[data-review-anchor="new:2"] .diff-text')!;
    const firstToken = line.querySelector('.diff-token')!;
    selectDiffLine(line);
    expect(mouseDown()).toBe(true);
    toggle();
    expect(wrap().getAttribute('aria-pressed')).toBe('true');
    expect(body().dataset.reviewWrap).toBe('true');
    expect(localStorage.getItem(REVIEW_WRAP_KEY)).toBe('wrap');
    expect(localStorage.getItem(REVIEW_LAYOUT_KEY)).toBeNull();
    expect(line.querySelector('.diff-token')).toBe(firstToken);
    expect(container.querySelector('[data-review-anchor="new:2"] .diff-text')).toBe(line);
    expect(diffTexts()).toEqual(APP_LINES);
    expect(document.getSelection()?.toString()).toBe(APP_LINES[2]);
    act(() => byTestId('review-quote-action').click());
    expect(onQuote).toHaveBeenCalledExactlyOnceWith({
      role: 'review', text: APP_LINES[2], detail: 'src/app.ts:2 (new)', turnId: '', messageId: null,
    });
    act(() => byTestId('review-copy-file-patch').click());
    await flush();
    expect(copyToClipboard).toHaveBeenCalledExactlyOnceWith(APP_DIFF, expect.any(Function), expect.any(HTMLElement), { exact: true });
    expect(reviewChanges).toHaveBeenCalledTimes(1);
    expect(exportReviewPatch).not.toHaveBeenCalled();
  });

  it('reveals a selected span when unwrapping without scrolling the surrounding pane or changing focus', async () => {
    await renderPanel();
    toggle();
    const pane = container.querySelector<HTMLElement>('.review-diff-pane')!;
    const lines = container.querySelector<HTMLElement>('.diff-lines')!;
    const line = lines.querySelector('[data-review-anchor="new:2"] .diff-text')!;
    Object.defineProperties(pane, { offsetHeight: { value: 200 }, clientHeight: { value: 200 } });
    Object.defineProperties(lines, { scrollWidth: { value: 1024 }, clientWidth: { value: 200 } });
    pane.getBoundingClientRect = () => new DOMRect(0, 0, 200, 200);
    lines.getBoundingClientRect = () => new DOMRect(0, 32, 200, 160);
    pane.focus();
    selectDiffLine(line);
    document.getSelection()!.getRangeAt(0).getBoundingClientRect = () => new DOMRect(512, 60, 60, 18);
    toggle();
    expect(document.activeElement).toBe(pane);
    expect(document.getSelection()?.toString()).toBe(APP_LINES[2]);
    expect(lines.scrollLeft).toBe(442);
    expect(pane.scrollTop).toBe(0);
    expect(pane.scrollLeft).toBe(0);
  });

  it('preserves a focused comment draft, caret and anchor on each reflow', async () => {
    await renderPanel();
    act(() => lineButton('new:3').click());
    await flush();
    const editor = container.querySelector<HTMLTextAreaElement>('[data-review-comment-input]')!;
    typeInto(editor, 'Review this line');
    editor.setSelectionRange(3, 10, 'backward');
    expect(mouseDown()).toBe(true);
    toggle();
    expect(document.activeElement).toBe(editor);
    expect(editor.value).toBe('Review this line');
    expect([editor.selectionStart, editor.selectionEnd, editor.selectionDirection]).toEqual([3, 10, 'backward']);
    act(() => container.querySelector<HTMLButtonElement>('[data-review-comment-action="save-comment"]')!.click());
    await flush();
    toggle();
    expect(container.querySelector('[data-review-comment-thread="new:3"]')?.textContent).toContain('Review this line');
    expect(localStorage.getItem(REVIEW_WRAP_KEY)).toBe('scroll');
    expect(reviewChanges).toHaveBeenCalledTimes(1);
  });

  it('retains the active Find match and query, including through a second layout change', async () => {
    await renderPanel();
    act(() => container.querySelector<HTMLButtonElement>('[aria-label="Find in changes"]')!.click());
    const field = container.querySelector<HTMLInputElement>('.review-find-bar input')!;
    act(() => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field, 'return');
      field.dispatchEvent(new Event('input', { bubbles: true }));
    });
    act(() => { field.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, key: 'Enter' })); });
    const hit = container.querySelector<HTMLElement>('[data-review-current]')!;
    expect(hit.closest('[data-review-anchor]')?.getAttribute('data-review-anchor')).toBe('new:3');
    const rect = vi.spyOn(hit, 'getClientRects');
    for (const wrapped of ['true', 'false']) {
      expect(mouseDown()).toBe(true);
      toggle();
      expect(body().dataset.reviewWrap).toBe(wrapped);
      expect(document.activeElement).toBe(field);
      expect(field.value).toBe('return');
      expect(container.querySelector('[data-review-current]')).toBe(hit);
      expect(container.querySelector('.review-find-bar [role=status]')?.textContent).toContain('2 of 2');
      expect(rect).toHaveBeenCalledOnce();
      rect.mockClear();
    }
    expect(reviewChanges).toHaveBeenCalledTimes(1);
  });

  it('wraps split columns without changing the compact fallback preference or dropping toolbar focus', async () => {
    localStorage.setItem(REVIEW_LAYOUT_KEY, 'split');
    localStorage.setItem(REVIEW_WRAP_KEY, '{bad setting}');
    await renderPanel();
    const pane = container.querySelector<HTMLElement>('.review-diff-pane')!;
    const resize = (width: number) => {
      Object.defineProperty(pane, 'clientWidth', { configurable: true, value: width });
      act(() => { window.dispatchEvent(new Event('resize')); });
    };
    resize(440);
    expect(body().dataset.reviewWrap).toBe('false');
    wrap().focus();
    resize(820);
    expect(container.querySelector('[data-review-layout="split"]')).not.toBeNull();
    expect(wrap().getAttribute('aria-disabled')).toBe('true');
    expect(wrap().getAttribute('aria-description')).toContain('always wrap');
    expect(wrap().getAttribute('aria-pressed')).toBe('true');
    expect(body().dataset.reviewWrap).toBe('true');
    toggle();
    expect(localStorage.getItem(REVIEW_WRAP_KEY)).toBe('{bad setting}');
    resize(480);
    expect(wrap().hasAttribute('aria-disabled')).toBe(false);
    expect(wrap().getAttribute('aria-pressed')).toBe('false');
    expect(document.activeElement).toBe(wrap());
    toggle();
    resize(800);
    resize(440);
    expect(wrap().getAttribute('aria-pressed')).toBe('true');
    expect(body().dataset.reviewWrap).toBe('true');
    expect(localStorage.getItem(REVIEW_LAYOUT_KEY)).toBe('split');
  });

  it('remembers only the layout setting, defers remote changes while selecting and keeps newer explicit intent', async () => {
    localStorage.setItem(REVIEW_WRAP_KEY, 'wrap');
    await renderPanel();
    expect(wrap().getAttribute('aria-pressed')).toBe('true');
    const line = container.querySelector('[data-review-anchor="new:2"] .diff-text')!;
    const remote = (value: string) => {
      localStorage.setItem(REVIEW_WRAP_KEY, value);
      act(() => { window.dispatchEvent(new StorageEvent('storage', { key: REVIEW_WRAP_KEY })); });
    };
    const release = () => act(() => {
      document.getSelection()?.removeAllRanges();
      document.dispatchEvent(new Event('selectionchange'));
    });
    selectDiffLine(line);
    remote('scroll');
    expect(body().dataset.reviewWrap).toBe('true');
    release();
    expect(body().dataset.reviewWrap).toBe('false');
    selectDiffLine(line);
    remote('scroll');
    toggle();
    release();
    expect(body().dataset.reviewWrap).toBe('true');
    act(() => row(UTIL_PATH).click());
    expect(body().dataset.reviewWrap).toBe('true');
    localStorage.clear();
    act(() => { window.dispatchEvent(new StorageEvent('storage', { key: null })); });
    expect(body().dataset.reviewWrap).toBe('false');
  });

  it('leaves the current window usable on storage failure and omits controls for a binary-only file', async () => {
    await renderPanel();
    const write = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => { throw new Error('full'); });
    try {
      toggle();
      expect(body().dataset.reviewWrap).toBe('true');
      expect(toasts).toContainEqual({ kind: 'info', text: 'Could not remember line wrapping. This view still changed.' });
    } finally {
      write.mockRestore();
    }
    vi.mocked(reviewChanges).mockResolvedValue(makeReview([BINARY_FILE]));
    await rerender({ refreshKey: 1 });
    expect(wrap()).toBeNull();
  });
});
