// @vitest-environment jsdom
// T102 DOM tests for Review intra-line word highlights + ignore whitespace:
//   * paired removed/added lines render `.diff-word` spans (add/remove) inside
//     T92 `.diff-token` spans while every `.diff-text` textContent stays the
//     exact raw code line; plain (unknown-language) word marks also render;
//     low-similarity / pure-addition diffs stay unmarked;
//   * comments add/edit/resolve still anchor on word-highlighted lines and T49
//     selection quoting still captures the raw line text;
//   * the `Inline changes` toggle hides/restores word marks without touching
//     tokens or text;
//   * `Ignore whitespace`: disabled + honest hint for Session, enabled for Git
//     sources; checking it requests `reviewChanges(..., true)`, shows a loading
//     state, resets collapse state, preserves/falls back selection, shows the
//     `Whitespace ignored` note + filtered review + empty-state copy; stale
//     responses are ignored, errors are retryable, Host rejection is clean;
//   * comments on lines hidden by the filter become detached (never deleted or
//     re-anchored) while comments on surviving lines stay current; copy and
//     export use the loaded filtered diff / same `ignoreWhitespace` flag.
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { ReviewPanel, type ReviewPanelProps } from '../components/ReviewPanel';
import type { ReviewFile, ReviewPatchExport, SessionReview } from '../contract';
import { subscribeToasts, type ToastKind } from '../lib/toastBus';

vi.mock('../contract', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../contract')>();
  return {
    ...actual,
    reviewChanges: vi.fn(),
    reviewSession: vi.fn(),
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
import { loadReviewComments } from '../lib/reviewComments';
import { REVIEW_LAYOUT_KEY } from '../lib/reviewLayout';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const SESSION_ID = '11111111-1111-4111-8111-111111111111';
const WORKSPACE = '/repo/alpha';
const COUNTER_PATH = 'src/counter.ts';
const SPACE_PATH = 'src/space.ts';
const EXTRA_PATH = 'src/extra.ts';
const NOTE_PATH = 'notes.txt';

// Paired removed/added lines: `1` → `2` on line 2, and a pure appended ` + 1`
// on the new side of line 3.
const WORD_DIFF = [
  'diff --git a/src/counter.ts b/src/counter.ts',
  'index 1111111..2222222 100644',
  '--- a/src/counter.ts',
  '+++ b/src/counter.ts',
  '@@ -1,4 +1,4 @@',
  ' export function counter() {',
  '-  let count = 1;',
  '-  return value;',
  '+  let count = 2;',
  '+  return value + 1;',
  ' }',
  '',
].join('\n');
const WORD_TEXTS = [
  'export function counter() {',
  '  let count = 1;',
  '  return value;',
  '  let count = 2;',
  '  return value + 1;',
  '}',
];

// Unfiltered (-w off): a whitespace-only pair on line 2 plus the real code
// change on line 3.
const COUNTER_UNFILTERED = [
  'diff --git a/src/counter.ts b/src/counter.ts',
  'index 1111111..2222222 100644',
  '--- a/src/counter.ts',
  '+++ b/src/counter.ts',
  '@@ -1,4 +1,4 @@',
  ' export function counter() {',
  '-  let  count = 1;',
  '-  return value;',
  '+  let count = 1;',
  '+  return value + 1;',
  ' }',
  '',
].join('\n');
// Filtered (host `git diff --ignore-all-space`): the whitespace-only pair is
// gone; line 2 is context (anchored to the new side) and line 3 still changes.
const COUNTER_FILTERED = [
  'diff --git a/src/counter.ts b/src/counter.ts',
  'index 1111111..2222222 100644',
  '--- a/src/counter.ts',
  '+++ b/src/counter.ts',
  '@@ -1,4 +1,4 @@',
  ' export function counter() {',
  '   let count = 1;',
  '-  return value;',
  '+  return value + 1;',
  ' }',
  '',
].join('\n');
const SPACE_DIFF = [
  'diff --git a/src/space.ts b/src/space.ts',
  'index 3333333..4444444 100644',
  '--- a/src/space.ts',
  '+++ b/src/space.ts',
  '@@ -1,1 +1,1 @@',
  '-const x = 1;',
  '+const  x  =  1;',
  '',
].join('\n');
const EXTRA_DIFF = [
  'diff --git a/src/extra.ts b/src/extra.ts',
  'index 5555555..6666666 100644',
  '--- a/src/extra.ts',
  '+++ b/src/extra.ts',
  '@@ -1,1 +1,1 @@',
  '-const extra = 1;',
  '+const extra = 2;',
  '',
].join('\n');
const LOW_SIMILARITY_DIFF = [
  'diff --git a/src/low.ts b/src/low.ts',
  '--- a/src/low.ts',
  '+++ b/src/low.ts',
  '@@ -1,1 +1,1 @@',
  '-const alpha = 1;',
  '+return omega + 2;',
  '',
].join('\n');
const ADDITION_ONLY_DIFF = [
  'diff --git a/src/added.ts b/src/added.ts',
  '--- /dev/null',
  '+++ b/src/added.ts',
  '@@ -0,0 +1,2 @@',
  '+const one = 1;',
  '+const two = 2;',
  '',
].join('\n');

function reviewFile(
  path: string,
  diff: string,
  status: ReviewFile['status'] = 'modified',
  additions = 2,
  deletions = 2,
): ReviewFile {
  return {
    path,
    status,
    additions,
    deletions,
    diff,
    binary: false,
    truncated: false,
  };
}

function makeReview(files: ReviewFile[], overrides: Partial<SessionReview> = {}): SessionReview {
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

const WORD_FILE = reviewFile(COUNTER_PATH, WORD_DIFF, 'modified', 2, 2);
const WORD_REVIEW = makeReview([WORD_FILE]);
const LOW_FILE = reviewFile('src/low.ts', LOW_SIMILARITY_DIFF, 'modified', 1, 1);
const ADDED_FILE = reviewFile('src/added.ts', ADDITION_ONLY_DIFF, 'added', 2, 0);
const PLAIN_FILE = reviewFile(NOTE_PATH, WORD_DIFF, 'modified', 2, 2);

const COUNTER_RAW_FILE = reviewFile(COUNTER_PATH, COUNTER_UNFILTERED, 'modified', 2, 2);
const COUNTER_FILTERED_FILE = reviewFile(COUNTER_PATH, COUNTER_FILTERED, 'modified', 1, 1);
const SPACE_FILE = reviewFile(SPACE_PATH, SPACE_DIFF, 'modified', 1, 1);
const EXTRA_FILE = reviewFile(EXTRA_PATH, EXTRA_DIFF, 'modified', 1, 1);
const GIT_META = {
  source: 'uncommitted' as const,
  base: null,
  bases: ['main'],
  current_branch: 'feature',
  is_git: true,
  label: 'Working tree',
};
const UNFILTERED_REVIEW = makeReview([COUNTER_RAW_FILE, SPACE_FILE, EXTRA_FILE], {
  ...GIT_META,
  ignore_whitespace: false,
});
const FILTERED_REVIEW = makeReview([COUNTER_FILTERED_FILE, EXTRA_FILE], {
  ...GIT_META,
  label: 'Working tree',
  ignore_whitespace: true,
});
const EMPTY_FILTERED_REVIEW = makeReview([], {
  ...GIT_META,
  ignore_whitespace: true,
});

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

async function flush(times = 5): Promise<void> {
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

function q<T extends HTMLElement = HTMLElement>(selector: string): T {
  const node = container.querySelector<T>(selector);
  if (node === null) throw new Error(`Missing ${selector}`);
  return node;
}

function qa<T extends HTMLElement = HTMLElement>(selector: string): T[] {
  return Array.from(container.querySelectorAll<T>(selector));
}

function byTestId<T extends HTMLElement = HTMLButtonElement>(id: string): T {
  return q<T>(`[data-testid="${id}"]`);
}

function whitespaceToggle(): HTMLInputElement {
  return byTestId<HTMLInputElement>('review-ignore-whitespace');
}

function row(path: string): HTMLButtonElement {
  return q<HTMLButtonElement>(`.review-row[data-review-path="${path}"]`);
}

function lineButton(key: string): HTMLButtonElement {
  return q<HTMLButtonElement>(`[data-review-comment-button="${key}"]`);
}

function diffTexts(): string[] {
  return qa('.review-diff .diff-text').map((node) => node.textContent ?? '');
}

function wordSpans(): HTMLElement[] {
  return qa('.review-diff .diff-word');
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

async function addComment(key: string, body: string): Promise<string> {
  act(() => lineButton(key).click());
  await flush();
  const input = q<HTMLTextAreaElement>('[data-review-comment-input]');
  typeInto(input, body);
  act(() => q<HTMLButtonElement>('[data-review-comment-action="save-comment"]').click());
  await flush();
  const thread = q<HTMLElement>(`[data-review-comment-thread="${key}"]`);
  const card = thread.querySelector<HTMLElement>('[data-review-comment-id]');
  if (card === null) throw new Error('Comment was not rendered');
  return card.getAttribute('data-review-comment-id') ?? '';
}

function commentAction(commentId: string, action: string): HTMLButtonElement | null {
  return container.querySelector<HTMLButtonElement>(
    `[data-review-comment-id="${commentId}"] [data-review-comment-action="${action}"]`,
  );
}

function toggleWhitespace(): void {
  act(() => whitespaceToggle().click());
}

function deferred<T>(): {
  promise: Promise<T>;
  resolve: (value: T) => void;
  reject: (reason?: unknown) => void;
} {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function exportResult(overrides: Partial<ReviewPatchExport> = {}): ReviewPatchExport {
  return {
    path: '/repo/alpha/review.patch',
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
  vi.mocked(reviewChanges).mockResolvedValue(WORD_REVIEW);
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

describe('Responsive split Review', () => {
  let resize: (width: number) => void;
  const layout = () => q('.review-diff-view').dataset.reviewLayout;
  const toggle = () => act(() => byTestId('review-layout').click());
  const column = (side: 'old' | 'new') => qa('.diff-text[data-review-column="' + side + '"]');

  beforeEach(() => {
    vi.stubGlobal('ResizeObserver', class {
      constructor(readonly notify: (entries: unknown[]) => void) {}
      observe(target: Element) {
        if (!target.matches('.review-diff-pane')) return;
        resize = (width) => act(() => this.notify([{ target, contentRect: { width } }]));
      }
      disconnect() {}
    });
  });
  afterEach(() => { vi.unstubAllGlobals(); });

  it('honors saved Split without changing anchors, words, tokens, comments, draft selection or patch bytes', async () => {
    await renderPanel();
    resize(800);
    expect(layout()).toBe('unified');
    expect(localStorage.getItem(REVIEW_LAYOUT_KEY)).toBeNull();
    act(() => byTestId('review-copy-file-patch').click());
    const patch = vi.mocked(copyToClipboard).mock.calls[0]![0];
    const original = lineButton('old:2');
    toggle();
    expect(layout()).toBe('split');
    expect(localStorage.getItem(REVIEW_LAYOUT_KEY)).toBe('split');
    expect(lineButton('old:2')).toBe(original);
    expect(column('old').map((item) => item.textContent)).toEqual([WORD_TEXTS[0], WORD_TEXTS[1], WORD_TEXTS[2], WORD_TEXTS[5]]);
    expect(column('new').map((item) => item.textContent)).toEqual([WORD_TEXTS[0], WORD_TEXTS[3], WORD_TEXTS[4], WORD_TEXTS[5]]);
    expect(qa('[data-review-anchor]')).toHaveLength(6);
    expect(qa('[data-review-comment-button]')).toHaveLength(6);
    expect(q('[data-review-anchor="old:2"]').style.gridRow).toBe(q('[data-review-anchor="new:2"]').style.gridRow);
    expect(q('[data-review-anchor="old:2"] .diff-token.diff-word-remove').textContent).toBe('1');
    expect(q('[data-review-anchor="new:2"] .diff-token.diff-word-add').textContent).toBe('2');
    const parent = await addComment('old:2', 'Check this old value');
    await addComment('new:2', 'Check this new value');
    act(() => commentAction(parent, 'reply')!.click());
    await flush();
    const draft = q<HTMLTextAreaElement>('[data-review-comment-input]');
    typeInto(draft, 'Reply about old');
    draft.focus();
    draft.setSelectionRange(2, 10, 'backward');
    resize(679);
    expect(layout()).toBe('unified');
    expect(byTestId('review-layout').getAttribute('aria-pressed')).toBe('true');
    expect(q('.review-layout-note').textContent).toContain('Widen Review for side-by-side diffs.');
    resize(681.75);
    expect(layout()).toBe('unified');
    resize(682);
    expect(layout()).toBe('split');
    expect(localStorage.getItem(REVIEW_LAYOUT_KEY)).toBe('split');
    expect(q('[data-review-comment-input]')).toBe(draft);
    expect(document.activeElement).toBe(draft);
    expect([draft.value, draft.selectionStart, draft.selectionEnd, draft.selectionDirection])
      .toEqual(['Reply about old', 2, 10, 'backward']);
    act(() => q<HTMLButtonElement>('[data-review-comment-action="save-comment"]').click());
    await flush();
    expect(q('[data-review-comment-thread="old:2"]').textContent).toContain('Reply about old');
    expect(q('[data-review-comment-thread="new:2"]').textContent).not.toContain('Reply about old');
    act(() => byTestId('review-copy-file-patch').click());
    expect(vi.mocked(copyToClipboard).mock.calls.at(-1)![0]).toBe(patch);
    vi.mocked(pickReviewPatchPath).mockResolvedValue('/repo/alpha/review.patch');
    vi.mocked(exportReviewPatch).mockResolvedValue(exportResult());
    act(() => byTestId('review-export-file-patch').click());
    await flush();
    expect(exportReviewPatch).toHaveBeenCalledWith('/repo/alpha/review.patch', {
      source: 'session', base: null, sessionId: SESSION_ID, file: COUNTER_PATH,
    });
    expect(reviewChanges).toHaveBeenCalledTimes(1);
  });

  it('copies or quotes just the selected side and waits through a selection or a live dock resize', async () => {
    localStorage.setItem(REVIEW_LAYOUT_KEY, 'split');
    await renderPanel();
    resize(680);
    expect(layout()).toBe('split');
    const pane = q('.review-diff-pane');
    pane.classList.add('is-dock-resizing');
    resize(500);
    expect(layout()).toBe('split');
    pane.classList.remove('is-dock-resizing');
    await act(async () => { window.dispatchEvent(new Event('pointerup')); });
    expect(layout()).toBe('unified');
    resize(900);
    const select = (from: HTMLElement, to: HTMLElement) => {
      const range = document.createRange();
      range.setStart(from, 0);
      range.setEnd(to, to.childNodes.length);
      window.getSelection()!.removeAllRanges();
      window.getSelection()!.addRange(range);
      act(() => { document.dispatchEvent(new Event('selectionchange')); });
    };
    const copy = () => {
      const event = new Event('copy', { bubbles: true, cancelable: true });
      const setData = vi.fn();
      Object.defineProperty(event, 'clipboardData', { value: { setData } });
      act(() => { pane.dispatchEvent(event); });
      expect(event.defaultPrevented).toBe(true);
      return setData;
    };
    select(column('old')[1]!, column('new')[2]!);
    expect(byTestId('review-quote-action').disabled).toBe(true);
    expect(copy()).not.toHaveBeenCalled();
    for (const side of ['old', 'new'] as const) {
      const items = column(side);
      const text = items.map((item) => item.textContent).join('\n');
      select(items[0]!, items.at(-1)!);
      resize(450);
      expect(layout()).toBe('split');
      expect(copy()).toHaveBeenCalledWith('text/plain', text);
      act(() => byTestId('review-quote-action').click());
      expect(onQuote).toHaveBeenLastCalledWith(expect.objectContaining({ text, role: 'review', detail: COUNTER_PATH + ':1-4 (' + side + ')' }));
      await flush();
      expect(layout()).toBe('unified');
      resize(900);
    }
    const old = column('old');
    select(old[0]!, old.at(-1)!);
    expect(byTestId('review-quote-action').disabled).toBe(false);
    localStorage.setItem(REVIEW_LAYOUT_KEY, 'unified');
    act(() => { window.dispatchEvent(new StorageEvent('storage', { key: REVIEW_LAYOUT_KEY })); });
    expect(layout()).toBe('split');
    expect(copy()).toHaveBeenCalledWith('text/plain', old.map((item) => item.textContent).join('\n'));
    toggle();
    expect(localStorage.getItem(REVIEW_LAYOUT_KEY)).toBe('unified');
    expect(layout()).toBe('unified');
    expect(window.getSelection()?.isCollapsed).toBe(true);
    expect(byTestId('review-quote-action').disabled).toBe(true);
  });

  it('keeps the first occurrence in either direction across the split threshold before any Find step', async () => {
    // Split visits the two hits on the new side of row 2 first. Unified
    // starts with the deletion on row 3 instead.
    const diff = WORD_DIFF.replace('-  return value;', '-  return 2;')
      .replace('+  let count = 2;', '+  let count = 2 + 2;');
    vi.mocked(reviewChanges).mockResolvedValue(makeReview([reviewFile(COUNTER_PATH, diff)]));
    localStorage.setItem(REVIEW_LAYOUT_KEY, 'split');
    await renderPanel();
    resize(900);
    act(() => q<HTMLButtonElement>('button[aria-label="Find in changes"]').click());
    const field = q<HTMLInputElement>('.review-find-bar input');
    const search = (value: string) => act(() => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field, value);
      field.dispatchEvent(new Event('input', { bubbles: true }));
    });
    const expectHit = (rank: number, row: string, occurrence: number) => {
      expect(q('.review-find-bar [role="status"]').textContent).toBe(rank + ' of 3, src/counter.ts · ' + row);
      const mark = q('[data-review-current]');
      expect(mark).toBe(mark.closest('.diff-text')!.querySelectorAll('.review-find-match')[occurrence]);
      expect(document.activeElement).toBe(field);
    };
    search('2');
    expectHit(1, 'After line 2', 0);
    resize(679);
    expectHit(2, 'After line 2', 0);
    resize(682);
    expectHit(1, 'After line 2', 0);
    resize(500);
    act(() => q<HTMLButtonElement>('.review-find-bar [aria-label="Next match"]').click());
    expectHit(3, 'After line 2', 1);
    resize(900);
    expectHit(2, 'After line 2', 1);
    resize(500);
    search('missing');
    expect(qa('[data-review-current]')).toHaveLength(0);
    search('2');
    expectHit(1, 'Before line 3', 0);
    resize(682);
    expectHit(3, 'Before line 3', 0);
    resize(679);
    expectHit(1, 'Before line 3', 0);
    act(() => q<HTMLButtonElement>('.review-wrap').click());
    expectHit(1, 'Before line 3', 0);
    expect(reviewChanges).toHaveBeenCalledOnce();
  });

  it('tracks a Find occurrence across reflow, with one context result and exact split copy and quote text', async () => {
    await renderPanel();
    resize(900);
    toggle();
    act(() => q<HTMLButtonElement>('button[aria-label="Find in changes"]').click());
    const field = q<HTMLInputElement>('.review-find-bar input');
    const search = (value: string) => act(() => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field, value);
      field.dispatchEvent(new Event('input', { bubbles: true }));
    });
    const status = () => q('.review-find-bar [role="status"]').textContent;
    const next = () => act(() => q<HTMLButtonElement>('.review-find-bar [aria-label="Next match"]').click());
    search('counter()');
    expect(status()).toBe('1 of 1, src/counter.ts · After line 1');
    expect(qa('.review-old-context .review-find-match').length).toBeGreaterThan(0);
    act(() => byTestId('review-collapse-file').click());
    expect(qa('.review-find-match')).toHaveLength(0);
    next();
    expect(qa('.review-find-match').length).toBeGreaterThan(0);

    search(';');
    next();
    expect(status()).toBe('2 of 4, src/counter.ts · After line 2');
    resize(500);
    expect(status()).toBe('3 of 4, src/counter.ts · After line 2');
    resize(900);
    expect(status()).toBe('2 of 4, src/counter.ts · After line 2');
    expect(document.activeElement).toBe(field);

    search('count = ');
    for (const side of ['old', 'new'] as const) {
      const items = column(side);
      const range = document.createRange();
      range.setStart(items[0]!, 0);
      range.setEnd(items.at(-1)!, items.at(-1)!.childNodes.length);
      const expected = items.map((node) => node.textContent).join('\n');
      window.getSelection()!.removeAllRanges();
      window.getSelection()!.addRange(range);
      act(() => { document.dispatchEvent(new Event('selectionchange')); });
      const event = new Event('copy', { bubbles: true, cancelable: true });
      const setData = vi.fn();
      Object.defineProperty(event, 'clipboardData', { value: { setData } });
      act(() => { q('.review-diff-pane').dispatchEvent(event); });
      expect(setData).toHaveBeenCalledWith('text/plain', expected);
      act(() => byTestId('review-quote-action').click());
      expect(onQuote).toHaveBeenLastCalledWith(expect.objectContaining({ text: expected, detail: COUNTER_PATH + ':1-4 (' + side + ')' }));
    }
  });

  it('defaults safely when the saved mode is malformed and survives a failed preference write', async () => {
    localStorage.setItem(REVIEW_LAYOUT_KEY, 'unknown');
    await renderPanel();
    resize(800);
    expect(layout()).toBe('unified');
    const write = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => { throw new Error('quota'); });
    try {
      toggle();
      expect(layout()).toBe('split');
      expect(toasts.some((toast) => toast.text.includes('Could not remember'))).toBe(true);
    } finally {
      write.mockRestore();
    }
  });
});

describe('T102 Review diff — word highlights with T92 tokens intact', () => {
  it('renders changed word spans on paired lines while Shiki tokens + exact raw text stay', async () => {
    await renderPanel();
    const view = q('.review-diff-view');
    expect(view.getAttribute('data-review-word-diff')).toBe('on');
    expect(view.getAttribute('data-review-highlight')).toBe('shiki');

    // Every row still reproduces the raw diff line exactly.
    expect(diffTexts()).toEqual(WORD_TEXTS);

    // Changed runs: old `1`, new `2`, new ` + 1`. The appended run spans an
    // operator token and a number token with different Shiki colours, so it is
    // two styled `.diff-word` spans whose text joins to ` + 1` (the raw text is
    // never altered). A single coloured token would stay one span.
    const spans = wordSpans();
    expect(spans.map((span) => span.textContent)).toEqual(['1', '2', ' + ', '1']);
    const removes = qa('.review-diff .diff-word-remove');
    const adds = qa('.review-diff .diff-word-add');
    expect(removes.map((span) => span.textContent)).toEqual(['1']);
    expect(adds.map((span) => span.textContent)).toEqual(['2', ' + ', '1']);
    expect(adds.map((span) => span.textContent).join('')).toBe('2 + 1');
    // Overlay spans are also Shiki token spans and keep a theme colour inline.
    for (const span of spans) {
      expect(span.classList.contains('diff-token')).toBe(true);
      expect((span.getAttribute('style') ?? '').includes('color')).toBe(true);
      expect(span.getAttribute('data-review-word-change')).toBe(
        span.classList.contains('diff-word-add') ? 'added' : 'removed',
      );
      expect(span.getAttribute('title')).toBe('Changed word');
    }
    // Unchanged tokens are still regular `.diff-token` spans (no word class).
    const plainTokens = qa('.review-diff .diff-token').filter(
      (span) => !span.classList.contains('diff-word'),
    );
    expect(plainTokens.length).toBeGreaterThan(4);

    // The changed old `1` row and new `2` row carry the word marks; unchanged
    // old `return value;` has none, and the added ` + 1` is marked on the new row.
    const oldLine = qa('.review-diff .diff-line-remove').find(
      (line) => line.querySelector('.diff-text')?.textContent === '  let count = 1;',
    );
    const newLine = qa('.review-diff .diff-line-add').find(
      (line) => line.querySelector('.diff-text')?.textContent === '  let count = 2;',
    );
    const appendedLine = qa('.review-diff .diff-line-add').find(
      (line) => line.querySelector('.diff-text')?.textContent === '  return value + 1;',
    );
    const unchangedRemove = qa('.review-diff .diff-line-remove').find(
      (line) => line.querySelector('.diff-text')?.textContent === '  return value;',
    );
    expect(oldLine?.querySelector('.diff-word-remove')?.textContent).toBe('1');
    expect(newLine?.querySelector('.diff-word-add')?.textContent).toBe('2');
    expect(
      Array.from(appendedLine?.querySelectorAll('.diff-word-add') ?? [])
        .map((node) => node.textContent)
        .join(''),
    ).toBe(' + 1');
    expect(unchangedRemove?.querySelector('.diff-word')).toBeNull();
    // The word marks never replace the T92 `.diff-token` / `.diff-text` contract.
    expect(oldLine?.querySelector('.diff-text')?.getAttribute('data-review-word-diff')).toBe(
      'true',
    );
    expect(unchangedRemove?.querySelector('.diff-text')?.getAttribute('data-review-word-diff')).toBe(
      'false',
    );
    expect(qa('.diff-line').length).toBe(6);
    expect(qa('.diff-ln').length).toBe(12);
    expect(qa('.diff-sign').length).toBe(6);
  });

  it('keeps word marks in plain mode for unknown languages (no Shiki tokens)', async () => {
    vi.mocked(reviewChanges).mockResolvedValue(makeReview([PLAIN_FILE], { is_git: false }));
    await renderPanel();
    const view = q('.review-diff-view');
    expect(view.getAttribute('data-review-highlight')).toBe('unknown-language');
    expect(view.getAttribute('data-review-word-diff')).toBe('on');
    expect(qa('.diff-token')).toHaveLength(0);
    expect(diffTexts()).toEqual(WORD_TEXTS);
    // Plain text has no token boundaries, so each changed range is one span:
    // old `1`, new `2`, new ` + 1`.
    expect(wordSpans().map((span) => span.textContent)).toEqual(['1', '2', ' + 1']);
    expect(wordSpans().every((span) => span.classList.contains('diff-token'))).toBe(false);
    expect(qa('.diff-word-remove').map((span) => span.textContent)).toEqual(['1']);
    expect(qa('.diff-word-add').map((span) => span.textContent)).toEqual(['2', ' + 1']);
  });

  it('leaves low-similarity pairs and pure additions unmarked (no word spans)', async () => {
    vi.mocked(reviewChanges).mockResolvedValue(makeReview([LOW_FILE, ADDED_FILE], { is_git: false }));
    await renderPanel();
    expect(wordSpans()).toHaveLength(0);
    expect(q('.review-diff-view').getAttribute('data-review-word-diff')).toBe('off');
    expect(qa('.diff-text').every((node) => node.getAttribute('data-review-word-diff') === 'false')).toBe(
      true,
    );
    // T92 still highlights these lines normally.
    expect(qa('.diff-token').length).toBeGreaterThan(0);
  });

  it('keeps Shiki colours and word classes when the scheme switches dark → light', async () => {
    await renderPanel();
    const changedText = () => wordSpans().map((span) => span.textContent).join('');
    const before = wordSpans().map((span) => span.getAttribute('style'));
    expect(changedText()).toBe('12 + 1');
    expect(wordSpans().length).toBeGreaterThanOrEqual(3);
    document.documentElement.dataset.resolvedScheme = 'light';
    act(() => {
      window.dispatchEvent(new Event('truongcode:appearance-change'));
    });
    await flush();
    expect(q('.review-diff-view').getAttribute('data-review-highlight')).toBe('shiki');
    // Shiki may split tokens differently per theme (the Light grammar can split
    // ` + 1` into more tokens), but the changed text and classes are identical.
    expect(changedText()).toBe('12 + 1');
    expect(qa('.diff-word-remove').map((span) => span.textContent).join('')).toBe('1');
    expect(qa('.diff-word-add').map((span) => span.textContent).join('')).toBe('2 + 1');
    expect(wordSpans().every((span) => span.classList.contains('diff-token'))).toBe(true);
    expect(wordSpans().every((span) => (span.getAttribute('style') ?? '').includes('color'))).toBe(
      true,
    );
    // Token colours were re-tokenized for Light, not left on the dark palette.
    expect(wordSpans().map((span) => span.getAttribute('style'))).not.toEqual(before);
    expect(diffTexts()).toEqual(WORD_TEXTS);
  });

  it('toggles inline word highlights off/on without changing tokens or raw text', async () => {
    await renderPanel();
    expect(wordSpans()).toHaveLength(4);
    const toggle = byTestId('review-inline-changes');
    expect(toggle.getAttribute('aria-pressed')).toBe('true');
    act(() => toggle.click());
    await flush();
    expect(wordSpans()).toHaveLength(0);
    expect(q('.review-diff-view').getAttribute('data-review-word-diff')).toBe('off');
    expect(toggle.getAttribute('aria-pressed')).toBe('false');
    expect(q('.review-panel').getAttribute('data-review-inline-changes')).toBe('false');
    // Shiki tokens and exact raw text are untouched by turning marks off.
    expect(qa('.diff-token').length).toBeGreaterThan(12);
    expect(diffTexts()).toEqual(WORD_TEXTS);
    expect(qa('.diff-text').every((node) => node.getAttribute('data-review-word-diff') === 'false')).toBe(
      true,
    );
    act(() => toggle.click());
    await flush();
    expect(wordSpans()).toHaveLength(4);
    expect(toggle.getAttribute('aria-pressed')).toBe('true');
    expect(diffTexts()).toEqual(WORD_TEXTS);
  });
});

describe('T102 word highlights — T77/T97 comments and T49 quoting stay intact', () => {
  it('adds, edits and resolves comments on word-highlighted lines with raw anchors', async () => {
    await renderPanel();
    const id = await addComment('new:2', 'why 2?');
    expect(container.querySelectorAll('.review-comment')).toHaveLength(1);
    expect(q('.review-comment-loc').textContent).toBe('src/counter.ts:2');
    expect(lineButton('new:2').getAttribute('aria-label')).toBe('Comment on line 2 — 1 comment');
    // The anchor stores the exact raw line, not the concatenated word spans.
    const saved = loadReviewComments();
    expect(saved).toHaveLength(1);
    expect(saved[0]?.lineText).toBe('  let count = 2;');
    expect(saved[0]?.side).toBe('new');
    expect(saved[0]?.line).toBe(2);
    // Word spans are still there below the comment thread.
    expect(wordSpans().map((span) => span.textContent)).toEqual(['1', '2', ' + ', '1']);

    // Edit through the same composer; the raw anchor stays.
    act(() => commentAction(id, 'edit')?.click());
    await flush();
    const input = q<HTMLTextAreaElement>('[data-review-comment-input]');
    typeInto(input, 'why 2? (edited)');
    act(() => q<HTMLButtonElement>('[data-review-comment-action="save-comment"]').click());
    await flush();
    expect(q('.review-comment-body').textContent).toBe('why 2? (edited)');
    expect(loadReviewComments()[0]?.lineText).toBe('  let count = 2;');
    expect(wordSpans().length).toBeGreaterThan(0);

    // Resolve: the thread collapses to its resolved bar; the line still shows
    // word marks and the anchor is unchanged.
    act(() => commentAction(id, 'resolve')?.click());
    await flush();
    expect(q('.review-thread-summary').textContent).toContain('Resolved');
    expect(loadReviewComments()[0]?.resolved).toBe(true);
    expect(wordSpans().map((span) => span.textContent)).toEqual(['1', '2', ' + ', '1']);
    expect(q('.diff-text[data-review-word-diff="true"]')).not.toBeNull();
  });

  it('T49 selection quoting of a word-highlighted line still returns the raw text', async () => {
    await renderPanel();
    const target = qa('.review-diff .diff-text').find(
      (node) => node.textContent === '  return value + 1;',
    );
    if (target === undefined) throw new Error('Missing highlighted added line');
    expect(
      Array.from(target.querySelectorAll('.diff-word-add'))
        .map((node) => node.textContent)
        .join(''),
    ).toBe(' + 1');
    selectDiffLine(target);
    expect(byTestId('review-quote-action').disabled).toBe(false);
    act(() => byTestId('review-quote-action').click());
    expect(onQuote).toHaveBeenCalledWith({
      role: 'review',
      text: '  return value + 1;',
      turnId: '',
      messageId: null,
      detail: 'src/counter.ts:3 (new)',
    });
  });
});

describe('T102 Ignore whitespace — Session disabled hint + Git toggle wiring', () => {
  beforeEach(() => {
    vi.mocked(reviewChanges).mockImplementation(
      (source = 'session', _base = null, _session = null, ignore = false) => {
        if (source === 'session') {
          return Promise.resolve(
            makeReview([COUNTER_RAW_FILE], {
              source: 'session',
              is_git: true,
              bases: ['main'],
              current_branch: 'feature',
              label: 'Session',
            }),
          );
        }
        return Promise.resolve(ignore ? FILTERED_REVIEW : UNFILTERED_REVIEW);
      },
    );
  });

  it('disables the toggle with an honest hint for Session and enables it for Git sources', async () => {
    await renderPanel();
    const toggle = whitespaceToggle();
    expect(toggle.disabled).toBe(true);
    expect(toggle.checked).toBe(false);
    expect(q('[data-review-whitespace-toggle]').getAttribute('data-review-whitespace-supported')).toBe(
      'false',
    );
    expect(q('[data-review-whitespace-toggle]').getAttribute('title')).toBe(
      'Ignore whitespace applies to Uncommitted, Branch and Committed reviews.',
    );
    expect(q('[data-review-whitespace-hint]').textContent).toBe(
      'Ignore whitespace applies to Uncommitted, Branch and Committed reviews.',
    );
    expect(q('.review-panel').getAttribute('data-review-whitespace-supported')).toBe('false');
    expect(q('.review-panel').getAttribute('data-review-whitespace-ignored')).toBe('false');
    expect(container.querySelector('[data-testid="review-whitespace-note"]')).toBeNull();
    const callsBefore = vi.mocked(reviewChanges).mock.calls.length;
    // Clicking a disabled checkbox does nothing — no request, no flag.
    toggle.click();
    await flush();
    expect(vi.mocked(reviewChanges).mock.calls.length).toBe(callsBefore);

    // Switch to Uncommitted: enabled, hint gone, still unchecked/off.
    act(() => q<HTMLButtonElement>('[data-review-source="uncommitted"]').click());
    await flush();
    expect(whitespaceToggle().disabled).toBe(false);
    expect(whitespaceToggle().checked).toBe(false);
    expect(container.querySelector('[data-review-whitespace-hint]')).toBeNull();
    expect(q('[data-review-whitespace-toggle]').getAttribute('data-review-whitespace-supported')).toBe(
      'true',
    );
    expect(vi.mocked(reviewChanges)).toHaveBeenLastCalledWith('uncommitted', null, SESSION_ID);
    expect(q('[data-review-whitespace-toggle]').getAttribute('title')).toBe(
      'Hide whitespace-only changes (git diff --ignore-all-space)',
    );

    // Back to Session: disabled again (and the Git preference is not sent).
    act(() => q<HTMLButtonElement>('[data-review-source="session"]').click());
    await flush();
    expect(whitespaceToggle().disabled).toBe(true);
    expect(whitespaceToggle().checked).toBe(false);
    expect(q('[data-review-whitespace-hint]').textContent).toBe(
      'Ignore whitespace applies to Uncommitted, Branch and Committed reviews.',
    );
    expect(vi.mocked(reviewChanges)).toHaveBeenLastCalledWith('session', null, SESSION_ID);
  });

  it('checking the toggle requests the filtered review, resets collapse, preserves selection and shows notes', async () => {
    await renderPanel();
    act(() => q<HTMLButtonElement>('[data-review-source="uncommitted"]').click());
    await flush();
    expect(diffTexts()).toContain('  let  count = 1;');
    expect(qa('.review-row')).toHaveLength(3);

    // Select the whitespace-only file and collapse its diff first.
    act(() => row(SPACE_PATH).click());
    await flush();
    expect(q('.review-diff-pane').getAttribute('data-review-path')).toBe(SPACE_PATH);
    act(() => byTestId('review-collapse-file').click());
    await flush();
    expect(q('.review-collapsed')).not.toBeNull();

    // Toggle on: request includes `true`, loading state shows, then the
    // filtered review replaces the rows; collapse resets and the vanished
    // selection falls back to the first file.
    const pending = deferred<SessionReview>();
    vi.mocked(reviewChanges).mockImplementationOnce(() => pending.promise);
    toggleWhitespace();
    expect(vi.mocked(reviewChanges)).toHaveBeenLastCalledWith(
      'uncommitted',
      null,
      SESSION_ID,
      true,
    );
    await flush(1);
    expect(container.textContent).toContain('Loading changes…');
    // Loading replaces the body: old rows are unmounted until the filtered
    // response arrives (the toolbar/toggle stays mounted).
    expect(qa('.review-row')).toHaveLength(0);
    expect(container.querySelector('.review-state')).not.toBeNull();
    await act(async () => {
      pending.resolve(FILTERED_REVIEW);
      await Promise.resolve();
    });
    await flush();
    expect(container.querySelector('.review-state')).toBeNull();
    expect(qa('.review-row').map((node) => node.getAttribute('data-review-path'))).toEqual([
      COUNTER_PATH,
      EXTRA_PATH,
    ]);
    expect(q('.review-diff-pane').getAttribute('data-review-path')).toBe(COUNTER_PATH);
    // Collapse state reset: the filtered diff is expanded (no collapsed bar).
    expect(container.querySelector('.review-collapsed')).toBeNull();
    expect(diffTexts()).toContain('  return value + 1;');
    // The whitespace-only pair is gone: the line is now context with the new
    // single-space spelling, never the removed double-space line.
    expect(diffTexts()).not.toContain('  let  count = 1;');
    expect(diffTexts()).toContain('  let count = 1;');
    expect(diffTexts()).toHaveLength(5);
    expect(whitespaceToggle().checked).toBe(true);
    expect(q('.review-panel').getAttribute('data-review-whitespace-ignored')).toBe('true');
    expect(byTestId('review-whitespace-note').textContent).toBe('Whitespace ignored');
    expect(q('[data-review-whitespace-note]').getAttribute('title')).toContain(
      'git diff --ignore-all-space',
    );
    expect(q('[data-review-summary]').textContent).toMatch(/2 files/);
    // The filtered diff still gets word marks (`+ 1` on the surviving pair).
    expect(qa('.diff-word-add').map((span) => span.textContent).join('')).toBe(' + 1');
    // Copy patch uses the loaded (filtered) diff, never the unfiltered one.
    act(() => byTestId('review-copy-patch').click());
    await flush();
    const copied = vi.mocked(copyToClipboard).mock.calls[0]?.[0] ?? '';
    expect(copied).toContain('+  return value + 1;');
    expect(copied).not.toContain('let  count');

    // Selecting a surviving file then toggling off keeps it selected (still
    // present in the unfiltered review) and restores the whitespace rows.
    act(() => row(EXTRA_PATH).click());
    await flush();
    expect(q('.review-diff-pane').getAttribute('data-review-path')).toBe(EXTRA_PATH);
    toggleWhitespace();
    await flush();
    expect(vi.mocked(reviewChanges)).toHaveBeenLastCalledWith('uncommitted', null, SESSION_ID);
    expect(whitespaceToggle().checked).toBe(false);
    expect(container.querySelector('[data-testid="review-whitespace-note"]')).toBeNull();
    expect(q('.review-panel').getAttribute('data-review-whitespace-ignored')).toBe('false');
    expect(qa('.review-row')).toHaveLength(3);
    expect(q('.review-diff-pane').getAttribute('data-review-path')).toBe(EXTRA_PATH);
    // Collapse state was reset by the toggle, so the previously collapsed
    // whitespace file is expanded when re-selected.
    act(() => row(SPACE_PATH).click());
    await flush();
    expect(container.querySelector('.review-collapsed')).toBeNull();
    expect(diffTexts()).toContain('const  x  =  1;');
  });

  it('keeps selected file on toggle when it survives the filter', async () => {
    await renderPanel();
    act(() => q<HTMLButtonElement>('[data-review-source="uncommitted"]').click());
    await flush();
    act(() => row(EXTRA_PATH).click());
    await flush();
    expect(q('.review-diff-pane').getAttribute('data-review-path')).toBe(EXTRA_PATH);
    toggleWhitespace();
    await flush();
    expect(whitespaceToggle().checked).toBe(true);
    expect(q('.review-diff-pane').getAttribute('data-review-path')).toBe(EXTRA_PATH);
    expect(diffTexts()).toContain('const extra = 2;');
    expect(qa('.review-row')).toHaveLength(2);
  });

  it('shows an honest filtered empty state when only whitespace changes remain', async () => {
    vi.mocked(reviewChanges).mockImplementation(
      (source = 'session', _base = null, _session = null, ignore = false) =>
        Promise.resolve(
          source === 'uncommitted' && ignore
            ? EMPTY_FILTERED_REVIEW
            : source === 'uncommitted'
              ? makeReview([SPACE_FILE], GIT_META)
              : makeReview([COUNTER_RAW_FILE], { ...GIT_META, source: 'session' }),
        ),
    );
    await renderPanel();
    act(() => q<HTMLButtonElement>('[data-review-source="uncommitted"]').click());
    await flush();
    expect(qa('.review-row')).toHaveLength(1);
    toggleWhitespace();
    await flush();
    expect(q('.review-empty-title').textContent).toBe(
      'No non-whitespace changes in the working tree.',
    );
    expect(q('[data-review-whitespace-empty-hint]').textContent).toBe(
      'Whitespace-only changes are hidden.',
    );
    expect(byTestId('review-whitespace-note').textContent).toBe('Whitespace ignored');
    expect(byTestId('review-copy-patch').disabled).toBe(true);
    expect(byTestId('review-export-patch').disabled).toBe(true);
  });
});

describe('T102 Ignore whitespace — comments, export, loading/error/stale guards', () => {
  beforeEach(() => {
    vi.mocked(reviewChanges).mockImplementation(
      (source = 'session', _base = null, _session = null, ignore = false) => {
        if (source === 'session') {
          return Promise.resolve(
            makeReview([COUNTER_RAW_FILE], {
              source: 'session',
              is_git: true,
              bases: ['main'],
              label: 'Session',
            }),
          );
        }
        return Promise.resolve(ignore ? FILTERED_REVIEW : UNFILTERED_REVIEW);
      },
    );
  });

  it('keeps comments saved: hidden lines become detached, surviving lines stay current', async () => {
    await renderPanel();
    act(() => q<HTMLButtonElement>('[data-review-source="uncommitted"]').click());
    await flush();
    // Comment on the whitespace-only removed line (old side line 2) and on the
    // surviving added code line (new side line 3).
    await addComment('old:2', 'old whitespace comment');
    await addComment('new:3', 'code change comment');
    expect(container.querySelectorAll('.review-comment')).toHaveLength(2);
    expect(loadReviewComments()).toHaveLength(2);
    expect(byTestId('review-comments-toggle').getAttribute('data-review-comment-total')).toBe('2');

    toggleWhitespace();
    await flush();
    // The old-side whitespace line no longer exists → detached, never deleted
    // and never re-anchored. The new-side code line still matches → inline.
    const saved = loadReviewComments();
    expect(saved).toHaveLength(2);
    expect(saved.map((comment) => comment.body).sort()).toEqual([
      'code change comment',
      'old whitespace comment',
    ]);
    const detached = q('[data-review-comments-detached]');
    expect(detached.textContent).toContain('old whitespace comment');
    expect(detached.textContent).toContain('isn’t on a line in this diff');
    expect(detached.textContent).toContain('Kept locally — they reappear when the line does.');
    const inlineThread = q<HTMLElement>('[data-review-comment-thread="new:3"]');
    expect(inlineThread.textContent).toContain('code change comment');
    // The workspace comment count is unchanged; nothing was silently dropped.
    expect(byTestId('review-comments-toggle').getAttribute('data-review-comment-total')).toBe('2');
    expect(q('[data-testid="review-comments-bar"]').textContent).toContain('2 comments');

    // Toggling back off restores the old-side line as a real thread again.
    toggleWhitespace();
    await flush();
    const restored = q<HTMLElement>('[data-review-comment-thread="old:2"]');
    expect(restored.textContent).toContain('old whitespace comment');
    expect(container.querySelector('[data-review-comments-detached]')).toBeNull();
    expect(loadReviewComments()).toHaveLength(2);
  });

  it('exports a patch with the same ignoreWhitespace flag (and keeps the old payload shape when off)', async () => {
    vi.mocked(pickReviewPatchPath).mockResolvedValue('/repo/alpha/review.patch');
    vi.mocked(exportReviewPatch).mockResolvedValue(exportResult());
    await renderPanel();
    act(() => q<HTMLButtonElement>('[data-review-source="uncommitted"]').click());
    await flush();
    toggleWhitespace();
    await flush();
    expect(whitespaceToggle().checked).toBe(true);

    act(() => byTestId('review-export-patch').click());
    await flush();
    expect(exportReviewPatch).toHaveBeenLastCalledWith('/repo/alpha/review.patch', {
      source: 'uncommitted',
      base: null,
      sessionId: SESSION_ID,
      file: null,
      ignoreWhitespace: true,
    });
    expect(toasts).toEqual([{ kind: 'success', text: 'Patch saved to review.patch.' }]);

    // File export carries the same flag.
    vi.mocked(pickReviewPatchPath).mockResolvedValue('/repo/alpha/review-counter.patch');
    vi.mocked(exportReviewPatch).mockResolvedValue(
      exportResult({ path: '/repo/alpha/review-counter.patch', files: 1 }),
    );
    act(() => byTestId('review-export-file-patch').click());
    await flush();
    expect(exportReviewPatch).toHaveBeenLastCalledWith('/repo/alpha/review-counter.patch', {
      source: 'uncommitted',
      base: null,
      sessionId: SESSION_ID,
      file: COUNTER_PATH,
      ignoreWhitespace: true,
    });

    // Toggling off returns to the pre-T102 payload (no ignoreWhitespace key).
    toggleWhitespace();
    await flush();
    vi.mocked(pickReviewPatchPath).mockResolvedValue('/repo/alpha/review-all.patch');
    act(() => byTestId('review-export-patch').click());
    await flush();
    expect(exportReviewPatch).toHaveBeenLastCalledWith('/repo/alpha/review-all.patch', {
      source: 'uncommitted',
      base: null,
      sessionId: SESSION_ID,
      file: null,
    });
  });

  it('shows a loading state, drops stale toggle responses and recovers from errors via Retry', async () => {
    await renderPanel();
    act(() => q<HTMLButtonElement>('[data-review-source="uncommitted"]').click());
    await flush();

    // Toggle on (slow), toggle off (fast): the stale filtered response must not
    // overwrite the newer unfiltered review.
    const slowFiltered = deferred<SessionReview>();
    const fastUnfiltered = deferred<SessionReview>();
    vi.mocked(reviewChanges)
      .mockImplementationOnce(() => slowFiltered.promise)
      .mockImplementationOnce(() => fastUnfiltered.promise);
    toggleWhitespace();
    expect(vi.mocked(reviewChanges)).toHaveBeenLastCalledWith(
      'uncommitted',
      null,
      SESSION_ID,
      true,
    );
    await flush(1);
    expect(container.textContent).toContain('Loading changes…');
    toggleWhitespace();
    expect(vi.mocked(reviewChanges)).toHaveBeenLastCalledWith('uncommitted', null, SESSION_ID);
    await flush(1);
    await act(async () => {
      fastUnfiltered.resolve(UNFILTERED_REVIEW);
      await Promise.resolve();
    });
    await flush();
    expect(container.querySelector('.review-state')).toBeNull();
    expect(qa('.review-row')).toHaveLength(3);
    // The stale filtered response arrives late → ignored.
    await act(async () => {
      slowFiltered.resolve(FILTERED_REVIEW);
      await Promise.resolve();
    });
    await flush();
    expect(qa('.review-row')).toHaveLength(3);
    expect(whitespaceToggle().checked).toBe(false);
    expect(q('.review-panel').getAttribute('data-review-whitespace-ignored')).toBe('false');

    // Host rejection → error state with the clean message + Retry; Retry
    // re-requests with the filter flag and recovers.
    vi.mocked(reviewChanges).mockRejectedValueOnce('git diff failed: boom');
    toggleWhitespace();
    await flush();
    const errorState = q('.review-state-error');
    const alert = q('.review-state-error .review-state-title');
    expect(alert.getAttribute('role')).toBe('alert');
    expect(alert.textContent).toBe('Couldn’t load changes.');
    expect(alert.querySelector('details, button')).toBeNull();
    expect(errorState.textContent).toContain('Couldn’t load changes.');
    expect(errorState.textContent).toContain('git diff failed: boom');
    expect(whitespaceToggle().checked).toBe(true);
    vi.mocked(reviewChanges).mockResolvedValueOnce(FILTERED_REVIEW);
    act(() => q<HTMLButtonElement>('.review-state-error button').click());
    await flush();
    expect(vi.mocked(reviewChanges)).toHaveBeenLastCalledWith(
      'uncommitted',
      null,
      SESSION_ID,
      true,
    );
    expect(container.querySelector('.review-state-error')).toBeNull();
    expect(qa('.review-row')).toHaveLength(2);
    expect(byTestId('review-whitespace-note').textContent).toBe('Whitespace ignored');
    expect(q('.review-panel').getAttribute('data-review-whitespace-ignored')).toBe('true');
  });

  it('supports branch source + explicit base and sends ignoreWhitespace with the branch request/export', async () => {
    const branchUnfiltered = makeReview([COUNTER_RAW_FILE, SPACE_FILE], {
      ...GIT_META,
      source: 'branch',
      base: 'main',
      bases: ['main', 'release'],
      label: 'vs main',
    });
    const branchFiltered = makeReview([COUNTER_FILTERED_FILE], {
      ...GIT_META,
      source: 'branch',
      base: 'main',
      bases: ['main', 'release'],
      label: 'vs main',
      ignore_whitespace: true,
    });
    vi.mocked(reviewChanges).mockImplementation((source = 'session', base = null, _s = null, ignore = false) => {
      if (source === 'session') {
        return Promise.resolve(
          makeReview([COUNTER_RAW_FILE], {
            ...GIT_META,
            source: 'session',
            label: 'Session',
            bases: ['main', 'release'],
          }),
        );
      }
      if (source !== 'branch') return Promise.resolve(WORD_REVIEW);
      return Promise.resolve(base === 'release' ? branchUnfiltered : ignore ? branchFiltered : branchUnfiltered);
    });
    vi.mocked(pickReviewPatchPath).mockResolvedValue('/repo/alpha/review-branch.patch');
    vi.mocked(exportReviewPatch).mockResolvedValue(exportResult({ path: '/repo/alpha/review-branch.patch' }));
    await renderPanel();
    act(() => q<HTMLButtonElement>('[data-review-source="branch"]').click());
    await flush();
    // Keep the toggle on while choosing an explicit base.
    toggleWhitespace();
    await flush();
    expect(whitespaceToggle().disabled).toBe(false);
    // Base select appears for branch; choose `release` (a new request with base).
    const select = byTestId<HTMLSelectElement>('review-base-select');
    act(() => {
      select.value = 'release';
      select.dispatchEvent(new Event('change', { bubbles: true }));
    });
    await flush();
    expect(vi.mocked(reviewChanges)).toHaveBeenLastCalledWith('branch', 'release', SESSION_ID, true);
    act(() => byTestId('review-export-patch').click());
    await flush();
    expect(exportReviewPatch).toHaveBeenLastCalledWith('/repo/alpha/review-branch.patch', {
      source: 'branch',
      base: 'release',
      sessionId: SESSION_ID,
      file: null,
      ignoreWhitespace: true,
    });
  });

  it('resets the toggle and inline-changes preference on close/session switch', async () => {
    await renderPanel();
    act(() => q<HTMLButtonElement>('[data-review-source="uncommitted"]').click());
    await flush();
    toggleWhitespace();
    await flush();
    expect(whitespaceToggle().checked).toBe(true);
    const inline = byTestId('review-inline-changes');
    act(() => inline.click());
    await flush();
    expect(byTestId('review-inline-changes').getAttribute('aria-pressed')).toBe('false');
    // Close then reopen: source resets to Session and both T102 toggles reset.
    await rerender({ open: false });
    await rerender({ open: true });
    expect(q('[data-review-sources]').getAttribute('data-review-source-current')).toBe('session');
    expect(q<HTMLButtonElement>('[data-review-source="session"]').getAttribute('aria-pressed')).toBe(
      'true',
    );
    expect(whitespaceToggle().disabled).toBe(true);
    expect(whitespaceToggle().checked).toBe(false);
    expect(byTestId('review-inline-changes').getAttribute('aria-pressed')).toBe('true');
    expect(vi.mocked(reviewChanges)).toHaveBeenLastCalledWith('session', null, SESSION_ID);
  });
});
