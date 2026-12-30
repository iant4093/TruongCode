// @vitest-environment jsdom
// T77 DOM tests for inline review line comments inside the Review tab:
// real-diff line anchors (add / context / old-side deletion), the line gutter
// button, inline composer validation + keyboard shortcuts, inline thread
// rendering, edit/delete confirmation, Send to chat quote drafts, hide/show
// toggle, local persistence across reload + session/source switches, workspace
// isolation, outdated (changed / moved / detached) detection after a diff
// refresh, kept-comment empty state and T49 selection quoting.

import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ReviewPanel, type ReviewPanelProps } from '../components/ReviewPanel';
import type { ReviewFile, SessionReview } from '../contract';
import {
  loadReviewComments,
  REVIEW_COMMENTS_STORAGE_KEY,
  REVIEW_COMMENTS_VERSION,
  REVIEW_COMMENT_ERRORS,
} from '../lib/reviewComments';
import type { QuoteDraft } from '../lib/messageQuotes';
import { reviewQuoteTarget, type ReviewCommentRequest } from '../lib/reviewCommentReveal';
import { REVIEW_BACKUP_KEY } from '../lib/reviewRecovery';
import { REVIEW_LAYOUT_KEY } from '../lib/reviewLayout';
import { MAX_REVIEW_DRAFTS, MAX_REVIEW_DRAFT_LENGTH, type ReviewDraftMemory } from '../lib/reviewDrafts';

vi.mock('../contract', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../contract')>();
  return { ...actual, reviewSession: vi.fn(), reviewChanges: vi.fn() };
});
import { reviewChanges } from '../contract';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const SESSION_ID = '11111111-1111-4111-8111-111111111111';
const SESSION_ID_2 = '22222222-2222-4222-8222-222222222222';
const WORKSPACE_A = '/repo/alpha';
const WORKSPACE_B = '/repo/beta';
const PATH = 'src/app.ts';

const APP_DIFF = [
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

const GONE_DIFF = [
  '--- a/src/gone.ts',
  '+++ /dev/null',
  '@@ -1,2 +0,0 @@',
  '-const gone = 1;',
  '-const goneToo = 2;',
  '',
].join('\n');

const APP_FILE: ReviewFile = {
  path: PATH,
  status: 'modified',
  additions: 2,
  deletions: 1,
  diff: APP_DIFF,
  binary: false,
  truncated: false,
};

const GONE_FILE: ReviewFile = {
  path: 'src/gone.ts',
  status: 'deleted',
  additions: 0,
  deletions: 2,
  diff: GONE_DIFF,
  binary: false,
  truncated: false,
};

const OTHER_FILE: ReviewFile = {
  path: 'src/other.ts',
  status: 'added',
  additions: 1,
  deletions: 0,
  diff: ['--- /dev/null', '+++ b/src/other.ts', '@@ -0,0 +1 @@', '+export const other = 1;', ''].join('\n'),
  binary: false,
  truncated: false,
};

function makeReview(
  files: ReviewFile[] = [APP_FILE, GONE_FILE],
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
let onQuote: (draft: QuoteDraft) => void;

async function settle(): Promise<void> {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
  });
}

function baseProps(overrides: Partial<ReviewPanelProps> = {}): ReviewPanelProps {
  return {
    open: true,
    sessionId: SESSION_ID,
    workspacePath: WORKSPACE_A,
    refreshKey: 0,
    onClose,
    onQuote,
    ...overrides,
  };
}

async function renderPanel(overrides: Partial<ReviewPanelProps> = {}): Promise<void> {
  props = baseProps(overrides);
  act(() => {
    root.render(createElement(ReviewPanel, { ...props }));
  });
  await settle();
}

async function rerender(next: Partial<ReviewPanelProps>): Promise<void> {
  Object.assign(props, next);
  act(() => {
    root.render(createElement(ReviewPanel, { ...props }));
  });
  await settle();
}

async function remount(overrides: Partial<ReviewPanelProps> = {}): Promise<void> {
  act(() => root.unmount());
  container.remove();
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
  await renderPanel(overrides);
}

function click(element: HTMLElement): void {
  act(() => {
    element.click();
  });
}

function pressKey(
  target: HTMLElement,
  key: string,
  init: KeyboardEventInit = {},
): void {
  act(() => {
    target.dispatchEvent(
      new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init }),
    );
  });
}

function typeInto(input: HTMLTextAreaElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')?.set;
  act(() => {
    setter?.call(input, value);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
}

function lineButton(key: string): HTMLButtonElement {
  const node = container.querySelector<HTMLButtonElement>(
    `[data-review-comment-button="${key}"]`,
  );
  if (node === null) throw new Error(`Missing line comment button ${key}`);
  return node;
}

function lineButtonKeys(): string[] {
  return Array.from(container.querySelectorAll<HTMLButtonElement>('[data-review-comment-button]')).map(
    (node) => node.getAttribute('data-review-comment-button') ?? '',
  );
}

function thread(key: string): HTMLElement | null {
  return container.querySelector<HTMLElement>(`[data-review-comment-thread="${key}"]`);
}

function articles(rootNode: ParentNode = container): HTMLElement[] {
  return Array.from(rootNode.querySelectorAll<HTMLElement>('[data-review-comment-id]'));
}

function composerEl(): HTMLElement | null {
  return container.querySelector<HTMLElement>('[data-review-composer]');
}

function textarea(): HTMLTextAreaElement {
  const node = container.querySelector<HTMLTextAreaElement>('[data-review-comment-input]');
  if (node === null) throw new Error('Missing review comment textarea');
  return node;
}

function composerAction(action: string): HTMLButtonElement {
  const node = container.querySelector<HTMLButtonElement>(
    `[data-review-composer] [data-review-comment-action="${action}"]`,
  );
  if (node === null) throw new Error(`Missing composer action ${action}`);
  return node;
}

function commentAction(commentId: string, action: string): HTMLButtonElement {
  const node = container.querySelector<HTMLButtonElement>(
    `[data-review-comment-id="${commentId}"] [data-review-comment-action="${action}"]`,
  );
  if (node === null) throw new Error(`Missing comment action ${action} for ${commentId}`);
  return node;
}

function toggleButton(): HTMLButtonElement {
  const node = container.querySelector<HTMLButtonElement>('[data-testid="review-comments-toggle"]');
  if (node === null) throw new Error('Missing comments toggle');
  return node;
}

function recoveryButton(label: string): HTMLButtonElement {
  const action = Array.from(container.querySelectorAll<HTMLButtonElement>(
    '[data-review-storage-warning] button, .review-backup button',
  )).find(button => button.textContent?.trim() === label);
  if (!action) throw new Error(`Missing recovery button ${label}`);
  return action;
}

function sourceTab(source: 'session' | 'uncommitted' | 'branch' | 'committed'): HTMLButtonElement {
  const node = container.querySelector<HTMLButtonElement>(`[data-review-source="${source}"]`);
  if (node === null) throw new Error(`Missing source tab ${source}`);
  return node;
}

function row(path: string): HTMLButtonElement {
  const node = container.querySelector<HTMLButtonElement>(`.review-row[data-review-path="${path}"]`);
  if (node === null) throw new Error(`Missing review row ${path}`);
  return node;
}

function selectTextNode(node: Node): void {
  const range = document.createRange();
  range.setStart(node, 0);
  range.setEnd(node, (node.textContent ?? '').length);
  const selection = window.getSelection();
  if (selection === null) throw new Error('jsdom selection unavailable');
  selection.removeAllRanges();
  selection.addRange(range);
  act(() => {
    document.dispatchEvent(new Event('selectionchange'));
  });
}

/**
 * T92: select a whole `.diff-text` line (token spans replace the single text
 * node once syntax highlighting is ready, so select the element's contents).
 */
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

async function openComposer(key: string): Promise<void> {
  click(lineButton(key));
  await settle();
}

async function addComment(key: string, body: string): Promise<string> {
  await openComposer(key);
  typeInto(textarea(), body);
  click(composerAction('save-comment'));
  await settle();
  // The newest persisted comment (appended last, stable order) is this one;
  // fall back to the last rendered card when storage is unavailable.
  const saved = stored();
  if (saved.length > 0) return saved[saved.length - 1].id;
  const list = articles();
  const last = list[list.length - 1];
  if (last === undefined) throw new Error('Comment was not rendered');
  return last.getAttribute('data-review-comment-id') ?? '';
}

function stored(): ReturnType<typeof loadReviewComments> {
  return loadReviewComments();
}

beforeEach(() => {
  localStorage.clear();
  vi.mocked(reviewChanges).mockReset();
  vi.mocked(reviewChanges).mockResolvedValue(REVIEW);
  onClose = vi.fn();
  onQuote = vi.fn();
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  localStorage.clear();
  window.getSelection()?.removeAllRanges();
  vi.restoreAllMocks();
  vi.clearAllMocks();
});

// ---------------------------------------------------------------------------
// Anchors + gutter markers
// ---------------------------------------------------------------------------

describe('ReviewPanel — line comment anchors + gutter (T77)', () => {
  it('renders a focusable comment button on every real diff line, anchored to the right side', async () => {
    await renderPanel();
    expect(lineButtonKeys()).toEqual(['new:1', 'old:2', 'new:2', 'new:3', 'new:4', 'new:5']);

    // Add line (new:2), context line (new:4), deletion line (old:2).
    expect(lineButton('new:2').getAttribute('aria-label')).toBe('Comment on line 2');
    expect(lineButton('new:4').getAttribute('aria-label')).toBe('Comment on line 4');
    expect(lineButton('old:2').getAttribute('aria-label')).toBe('Comment on line 2 (old)');
    expect(lineButton('old:2').getAttribute('title')).toBe('Add a comment on line 2');
    // Every real line remains keyboard reachable through one tab stop.
    const active = () => lineButtonKeys().filter(key => lineButton(key).tabIndex === 0);
    expect(active()).toEqual(['new:1']);
    lineButton('new:1').focus();
    for (const key of ['old:2', 'new:2', 'new:3']) {
      pressKey(document.activeElement as HTMLElement, 'ArrowDown');
      expect(document.activeElement).toBe(lineButton(key));
      expect(active()).toEqual([key]);
    }
    expect(lineButton('new:3').tagName).toBe('BUTTON');
    expect(lineButton('new:3').tabIndex).toBe(0);
    // No line has a comment marker yet.
    expect(container.querySelectorAll('[data-review-comment-id]')).toHaveLength(0);
    expect(container.querySelectorAll('[data-review-comment-count]')).toHaveLength(0);
    const toggle = toggleButton();
    expect(toggle.getAttribute('aria-label')).toBe('Hide comments');
    expect(toggle.getAttribute('aria-pressed')).toBe('true');
    expect(toggle.getAttribute('data-review-comment-total')).toBe('0');
    // T49 selection quote stays present and disabled without a selection.
    expect(container.querySelector<HTMLButtonElement>('[data-testid="review-quote-action"]')?.disabled).toBe(true);
  });

  it('enters a diff once, moves through real lines and opens only the focused note without saving it', async () => {
    const changed = { ...OTHER_FILE, additions: 24, diff: [
      '--- /dev/null', '+++ b/src/other.ts', '@@ -0,0 +1,24 @@',
      ...Array.from({ length: 24 }, (_, i) => '+line ' + (i + 1)), '',
    ].join('\n') };
    vi.mocked(reviewChanges).mockResolvedValue(makeReview([APP_FILE, GONE_FILE, changed]));
    await renderPanel();
    const pane = () => container.querySelector<HTMLElement>('[data-review-diff]')!;
    const move = (key: string, target: string) => {
      pressKey(document.activeElement as HTMLElement, key);
      expect(document.activeElement).toBe(lineButton(target));
      expect(lineButtonKeys().filter(k => lineButton(k).tabIndex === 0)).toEqual([target]);
    };
    pane().focus();
    move('Enter', 'new:1');
    move('ArrowUp', 'new:1');
    move('ArrowDown', 'old:2');
    pressKey(lineButton('old:2'), 'c');
    expect(textarea().getAttribute('aria-label')).toBe('Comment on src/app.ts:2 (old)');
    expect(document.activeElement).toBe(textarea());
    move('Escape', 'old:2');
    move('End', 'new:5');
    move('ArrowDown', 'new:5');
    move('Home', 'new:1');
    click(row(changed.path));
    pane().focus();
    move('Enter', 'new:1');
    move('PageDown', 'new:21');
    move('PageDown', 'new:24');
    move('PageUp', 'new:4');
    pressKey(lineButton('new:4'), 'Enter');
    expect(textarea().getAttribute('aria-label')).toBe('Comment on src/other.ts:4');
    typeInto(textarea(), 'current note');
    lineButton('new:4').focus();
    move('ArrowDown', 'new:5');
    pressKey(lineButton('new:5'), 'Enter', { shiftKey: true });
    expect(textarea().value).toBe('current note');
    expect(textarea().getAttribute('aria-label')).toBe('Comment on src/other.ts:4–5');
    move('Escape', 'new:4');
    click(row(GONE_FILE.path));
    pane().focus();
    move('Enter', 'old:1');
    move('End', 'old:2');
    pressKey(lineButton('old:2'), 'C');
    expect(textarea().getAttribute('aria-label')).toBe('Comment on src/gone.ts:2 (old)');
    expect(stored()).toEqual([]);
    expect(onQuote).not.toHaveBeenCalled();
    expect(reviewChanges).toHaveBeenCalledOnce();
  });

  it('uses displayed pairs in a split hunk and reindexes the same cursor on a compact resize', async () => {
    localStorage.setItem(REVIEW_LAYOUT_KEY, 'split');
    await renderPanel();
    const pane = container.querySelector<HTMLElement>('[data-review-diff]')!;
    const resize = (width: number) => {
      Object.defineProperty(pane, 'clientWidth', { configurable: true, value: width });
      act(() => { window.dispatchEvent(new Event('resize')); });
    };
    resize(810);
    expect(container.querySelector('[data-review-layout="split"]')).not.toBeNull();
    lineButton('new:1').focus();
    pressKey(lineButton('new:1'), 'ArrowDown');
    expect(document.activeElement).toBe(lineButton('new:2'));
    pressKey(lineButton('new:2'), 'ArrowLeft');
    expect(document.activeElement).toBe(lineButton('old:2'));
    pressKey(lineButton('old:2'), 'ArrowRight');
    expect(document.activeElement).toBe(lineButton('new:2'));
    pressKey(lineButton('new:2'), 'ArrowDown');
    expect(document.activeElement).toBe(lineButton('new:3'));
    pressKey(lineButton('new:3'), 'ArrowLeft');
    expect(document.activeElement).toBe(lineButton('new:3'));
    resize(480);
    expect(container.querySelector('[data-review-layout="unified"]')).not.toBeNull();
    expect(document.activeElement).toBe(lineButton('new:3'));
    pressKey(lineButton('new:3'), 'ArrowUp');
    pressKey(lineButton('new:2'), 'ArrowUp');
    expect(document.activeElement).toBe(lineButton('old:2'));
    expect(reviewChanges).toHaveBeenCalledOnce();
  });

  it('retires a previous line on collapse, a delayed same-path refresh and a replacement chat', async () => {
    await renderPanel();
    const collapse = container.querySelector<HTMLButtonElement>('[aria-label="Collapse file"]')!;
    const first = lineButton('new:4');
    first.focus();
    click(collapse);
    expect(first.isConnected).toBe(false);
    pressKey(first, 'c');
    click(container.querySelector<HTMLButtonElement>('[aria-label="Expand file"]')!);
    expect(lineButton('new:1').tabIndex).toBe(0);
    const old = lineButton('old:2');
    old.focus();
    let finish!: (result: SessionReview) => void;
    vi.mocked(reviewChanges).mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
    await rerender({ refreshKey: 1 });
    pressKey(old, 'c');
    click(old);
    expect(composerEl()).toBeNull();
    await act(async () => finish(makeReview([{ ...APP_FILE, diff: APP_DIFF.replace('hi ', 'hello ') }])));
    const current = lineButton('old:2');
    expect(current).not.toBe(old);
    expect(current.tabIndex).toBe(-1);
    expect(lineButton('new:1').tabIndex).toBe(0);
    current.focus();
    vi.mocked(reviewChanges).mockResolvedValue({ ...REVIEW, session_id: SESSION_ID_2 });
    await rerender({ sessionId: SESSION_ID_2 });
    pressKey(current, 'Enter');
    expect(composerEl()).toBeNull();
    expect(lineButton('new:1').tabIndex).toBe(0);
    expect(lineButton('old:2').tabIndex).toBe(-1);
    expect(stored()).toEqual([]);
  });

  it('anchors old-side comments to removed lines (including a deleted file) and keeps sides separate', async () => {
    await renderPanel();
    await addComment('old:2', 'removed too soon');
    const oldThread = thread('old:2');
    expect(oldThread?.querySelector('[data-review-comment-status="current"]')).toBeTruthy();
    expect(oldThread?.textContent).toContain('src/app.ts:2 (old)');
    // Same line number on the new side stays untouched.
    expect(thread('new:2')).toBeNull();
    expect(lineButton('old:2').getAttribute('aria-label')).toContain('1 comment');
    expect(lineButton('new:2').getAttribute('aria-label')).toBe('Comment on line 2');

    // Deleted file: every line is old-side; add another comment there.
    click(row('src/gone.ts'));
    await settle();
    expect(lineButtonKeys()).toEqual(['old:1', 'old:2']);
    await addComment('old:1', 'deleted file note');
    expect(thread('old:1')?.textContent).toContain('src/gone.ts:1 (old)');
    expect(stored().map((comment) => [comment.path, comment.side, comment.line])).toEqual([
      [PATH, 'old', 2],
      ['src/gone.ts', 'old', 1],
    ]);

    // Back to the modified file: the old-side comment is still on old:2 only.
    click(row(PATH));
    await settle();
    expect(thread('old:2')?.textContent).toContain('removed too soon');
    expect(thread('new:2')).toBeNull();
  });
});

// ---------------------------------------------------------------------------
// Composer: open, focus, validation, save, markers
// ---------------------------------------------------------------------------

describe('ReviewPanel — inline comment composer (T77)', () => {
  it('opens under the clicked line with focus, validates empty input and saves trimmed text inline', async () => {
    await renderPanel();
    await openComposer('new:2');
    const box = composerEl();
    expect(box?.getAttribute('data-review-composer')).toBe('new:2');
    expect(box?.getAttribute('data-review-composer-mode')).toBe('new');
    expect(box?.closest('[data-review-comment-thread="new:2"]')).toBeTruthy();
    expect(thread('new:2')?.querySelector('[data-review-comment-input]')).toBe(textarea());
    expect(textarea().getAttribute('aria-label')).toBe('Comment on src/app.ts:2');
    expect(document.activeElement).toBe(textarea());
    expect(box?.textContent).toContain('Add comment');
    expect(box?.querySelector('.review-comment-length')?.textContent).toBe('0/4,000');

    // Empty save: error, no comment, composer stays open and focused.
    click(composerAction('save-comment'));
    await settle();
    expect(container.querySelector('[data-review-comment-error]')?.textContent).toContain(
      REVIEW_COMMENT_ERRORS.empty,
    );
    expect(textarea().getAttribute('aria-invalid')).toBe('true');
    expect(articles()).toHaveLength(0);
    expect(stored()).toEqual([]);
    expect(document.activeElement).toBe(textarea());

    // Whitespace-only is still empty.
    typeInto(textarea(), '   \n  ');
    expect(container.querySelector('[data-review-comment-error]')).toBeNull();
    click(composerAction('save-comment'));
    await settle();
    expect(container.querySelector('[data-review-comment-error]')?.textContent).toContain(
      REVIEW_COMMENT_ERRORS.empty,
    );
    expect(articles()).toHaveLength(0);

    // Save a real comment: composer closes, inline thread + gutter marker render.
    typeInto(textarea(), '  Why this prefix?  ');
    expect(composerEl()?.querySelector('.review-comment-length')?.textContent).toBe('16/4,000');
    click(composerAction('save-comment'));
    await settle();
    expect(composerEl()).toBeNull();
    const list = articles();
    expect(list).toHaveLength(1);
    const card = list[0];
    expect(card.getAttribute('data-review-comment-status')).toBe('current');
    expect(card.querySelector('.review-comment-author')?.textContent).toBe('You');
    expect(card.querySelector('.review-comment-time')?.textContent).toBe('just now');
    expect(card.querySelector('.review-comment-body')?.textContent).toBe('Why this prefix?');
    expect(card.querySelector('.review-comment-loc')?.textContent).toBe('src/app.ts:2');
    // Inline under the add line; no detached section.
    expect(thread('new:2')?.contains(card)).toBe(true);
    expect(container.querySelector('[data-review-comments-detached]')).toBeNull();

    // Gutter marker + count, toolbar total, file-row badge.
    expect(lineButton('new:2').querySelector('[data-review-comment-count]')?.textContent).toBe('1');
    expect(lineButton('new:2').getAttribute('aria-label')).toBe(
      'Comment on line 2 — 1 comment',
    );
    expect(toggleButton().getAttribute('data-review-comment-total')).toBe('1');
    expect(toggleButton().textContent).toContain('1');
    expect(
      row(PATH).querySelector('[data-review-file-comment-count]')?.getAttribute('data-review-file-comment-count'),
    ).toBe('1');
    expect(
      container.querySelector('[data-review-diff-comment-total]')?.getAttribute('data-review-diff-comment-total'),
    ).toBe('1');
    // Focus returns to the line's gutter button after saving.
    expect(document.activeElement).toBe(lineButton('new:2'));

    // Persisted: trimmed body, anchor from the real diff line, provenance scope.
    const saved = stored();
    expect(saved).toHaveLength(1);
    expect(saved[0]).toMatchObject({
      workspacePath: WORKSPACE_A,
      sessionId: SESSION_ID,
      source: 'session',
      path: PATH,
      oldPath: null,
      side: 'new',
      line: 2,
      lineText: '  const prefix = "hello";',
      hunkKey: '@@ -1,4 +1,5 @@',
      body: 'Why this prefix?',
      author: 'You',
    });
    expect(saved[0].updatedAt).toBe(saved[0].createdAt);
  });

  it('supports multiple comments per line, ordered chronologically, and context-line comments', async () => {
    await renderPanel();
    const first = await addComment('new:2', 'first note');
    const second = await addComment('new:2', 'second note');
    expect(first).not.toBe(second);
    expect(articles().map((card) => card.querySelector('.review-comment-body')?.textContent)).toEqual([
      'first note',
      'second note',
    ]);
    expect(lineButton('new:2').querySelector('[data-review-comment-count]')?.textContent).toBe('2');
    expect(lineButton('new:2').getAttribute('aria-label')).toBe('Comment on line 2 — 2 comments');
    expect(toggleButton().getAttribute('data-review-comment-total')).toBe('2');
    expect(articles().every((card) => card.getAttribute('data-review-comment-status') === 'current')).toBe(true);

    // Context line is anchored on the new side (new:4) with its real text.
    const contextId = await addComment('new:4', 'context note');
    const contextCard = container.querySelector<HTMLElement>(
      `[data-review-comment-id="${contextId}"]`,
    );
    expect(contextCard?.closest('[data-review-comment-thread="new:4"]')).toBeTruthy();
    expect(contextCard?.querySelector('.review-comment-loc')?.textContent).toBe('src/app.ts:4');
    const contextSaved = stored().find((comment) => comment.id === contextId);
    expect(contextSaved).toMatchObject({
      side: 'new',
      line: 4,
      lineText: '}',
      hunkKey: '@@ -1,4 +1,5 @@',
    });
  });

  it('keeps the composer open on an over-cap body with a live error and rejects saving', async () => {
    await renderPanel();
    await openComposer('new:2');
    typeInto(textarea(), 'x'.repeat(4001));
    expect(container.querySelector('.review-comment-length')?.textContent).toBe('4,001/4,000');
    expect(container.querySelector('.review-comment-length')?.classList.contains('is-over')).toBe(true);
    expect(container.querySelector('[data-review-comment-error]')?.textContent).toContain(
      REVIEW_COMMENT_ERRORS.tooLong,
    );
    click(composerAction('save-comment'));
    await settle();
    expect(composerEl()).not.toBeNull();
    expect(articles()).toHaveLength(0);
    expect(stored()).toEqual([]);
    // Trimming back under the cap clears the error and saves.
    typeInto(textarea(), `  ${'x'.repeat(4000)}  `);
    expect(container.querySelector('[data-review-comment-error]')).toBeNull();
    click(composerAction('save-comment'));
    await settle();
    expect(composerEl()).toBeNull();
    expect(articles()).toHaveLength(1);
  });

  it('saves with Cmd/Ctrl+Enter and cancels with Esc without closing the panel', async () => {
    await renderPanel({ expanded: true });
    await openComposer('new:3');
    typeInto(textarea(), 'meta enter note');
    pressKey(textarea(), 'Enter', { metaKey: true });
    await settle();
    expect(composerEl()).toBeNull();
    expect(articles()).toHaveLength(1);
    expect(articles()[0].querySelector('.review-comment-body')?.textContent).toBe('meta enter note');
    expect(document.activeElement).toBe(lineButton('new:3'));

    // Ctrl+Enter also saves (Windows/Linux chord).
    await openComposer('old:2');
    typeInto(textarea(), 'ctrl enter note');
    pressKey(textarea(), 'Enter', { ctrlKey: true });
    await settle();
    expect(articles()).toHaveLength(2);
    expect(stored()).toHaveLength(2);

    // Esc cancels the draft: composer closes, no comment, panel stays expanded.
    await openComposer('new:5');
    typeInto(textarea(), 'discard me');
    pressKey(textarea(), 'Escape');
    await settle();
    expect(composerEl()).toBeNull();
    expect(articles()).toHaveLength(2);
    expect(stored()).toHaveLength(2);
    expect(onClose).not.toHaveBeenCalled();
    expect(
      container.querySelector('.review-panel')?.getAttribute('data-review-expanded'),
    ).toBe('true');
    expect(document.activeElement).toBe(lineButton('new:5'));
    // A bare Enter in the textarea does not save (newline only).
    await openComposer('new:5');
    typeInto(textarea(), 'line one');
    pressKey(textarea(), 'Enter');
    await settle();
    expect(composerEl()).not.toBeNull();
    expect(articles()).toHaveLength(2);
    pressKey(textarea(), 'Escape');
    await settle();
  });
});

// ---------------------------------------------------------------------------
// Edit + delete
// ---------------------------------------------------------------------------

describe('ReviewPanel — edit + delete comment (T77)', () => {
  it('edits inline with a prefilled composer, keeps the id/anchor, and marks the comment edited', async () => {
    await renderPanel();
    const id = await addComment('new:2', 'original body');
    const before = stored()[0];
    click(commentAction(id, 'edit'));
    await settle();
    const box = composerEl();
    expect(box?.getAttribute('data-review-composer-mode')).toBe('edit');
    expect(box?.getAttribute('data-review-composer')).toBe('new:2');
    expect(box?.textContent).toContain('Edit comment');
    expect(box?.textContent).toContain('src/app.ts:2');
    expect(textarea().value).toBe('original body');
    expect(textarea().getAttribute('aria-label')).toBe('Edit comment on src/app.ts:2');
    expect(document.activeElement).toBe(textarea());
    // The card body is hidden while its edit composer is open; actions remain hidden.
    expect(container.querySelector(`[data-review-comment-id="${id}"] .review-comment-body`)).toBeNull();
    // Only one composer renders for the line.
    expect(container.querySelectorAll('[data-review-composer]')).toHaveLength(1);

    typeInto(textarea(), 'revised body');
    click(composerAction('save-comment'));
    await settle();
    expect(composerEl()).toBeNull();
    const card = container.querySelector<HTMLElement>(`[data-review-comment-id="${id}"]`);
    expect(card?.querySelector('.review-comment-body')?.textContent).toBe('revised body');
    expect(card?.querySelector('.review-comment-edited')?.textContent).toBe('edited');
    expect(card?.getAttribute('data-review-comment-status')).toBe('current');
    const after = stored()[0];
    expect(after.id).toBe(id);
    expect(after.body).toBe('revised body');
    expect(after.createdAt).toBe(before.createdAt);
    expect(after.updatedAt).toBeGreaterThanOrEqual(before.updatedAt);
    expect(after.line).toBe(2);
    expect(after.lineText).toBe(before.lineText);
    expect(document.activeElement).toBe(lineButton('new:2'));

    // Editing to blank is rejected without losing the saved comment.
    click(commentAction(id, 'edit'));
    await settle();
    typeInto(textarea(), '   ');
    click(composerAction('save-comment'));
    await settle();
    expect(container.querySelector('[data-review-comment-error]')?.textContent).toContain(
      REVIEW_COMMENT_ERRORS.empty,
    );
    expect(textarea().value).toBe('   ');
    expect(stored()[0].body).toBe('revised body');
    // Cancel leaves the comment untouched and returns focus to its line.
    click(composerAction('cancel-composer'));
    await settle();
    expect(composerEl()).toBeNull();
    expect(container.querySelector(`[data-review-comment-id="${id}"] .review-comment-body`)?.textContent).toBe(
      'revised body',
    );
    expect(document.activeElement).toBe(lineButton('new:2'));

    // Cancel on an edit also restores without saving.
    click(commentAction(id, 'edit'));
    await settle();
    typeInto(textarea(), 'never saved');
    pressKey(textarea(), 'Escape');
    await settle();
    expect(composerEl()).toBeNull();
    expect(stored()[0].body).toBe('revised body');
  });

  it('asks for inline confirmation before deleting and supports Cancel / Esc / confirm', async () => {
    await renderPanel();
    const id = await addComment('new:2', 'keep unless confirmed');
    const article = () => container.querySelector<HTMLElement>(`[data-review-comment-id="${id}"]`);

    click(commentAction(id, 'delete'));
    await settle();
    expect(article()?.querySelector('[data-review-comment-confirm]')).toBeTruthy();
    expect(article()?.textContent).toContain('Delete this comment?');
    // Destructive actions hide while confirming; Cancel receives focus.
    expect(article()?.querySelector('[data-review-comment-action="delete"]')).toBeNull();
    const cancel = article()?.querySelector<HTMLButtonElement>(
      '[data-review-comment-action="cancel-delete"]',
    );
    expect(document.activeElement).toBe(cancel);
    expect(articles()).toHaveLength(1);
    expect(stored()).toHaveLength(1);

    // Cancel keeps the comment and returns focus to its Delete action.
    click(commentAction(id, 'cancel-delete'));
    await settle();
    expect(article()?.querySelector('[data-review-comment-confirm]')).toBeNull();
    expect(article()?.querySelector('.review-comment-body')?.textContent).toBe('keep unless confirmed');
    expect(document.activeElement).toBe(commentAction(id, 'delete'));

    // Esc inside the confirmation is handled there: no deletion, no panel close.
    click(commentAction(id, 'delete'));
    await settle();
    pressKey(commentAction(id, 'cancel-delete'), 'Escape');
    await settle();
    expect(article()?.querySelector('[data-review-comment-confirm]')).toBeNull();
    expect(articles()).toHaveLength(1);
    expect(stored()).toHaveLength(1);
    expect(onClose).not.toHaveBeenCalled();

    // Confirm deletes: card, marker, count and storage all drop it; focus → gutter.
    click(commentAction(id, 'delete'));
    await settle();
    click(commentAction(id, 'confirm-delete'));
    await settle();
    expect(articles()).toHaveLength(0);
    expect(thread('new:2')).toBeNull();
    expect(lineButton('new:2').querySelector('[data-review-comment-count]')).toBeNull();
    expect(lineButton('new:2').getAttribute('aria-label')).toBe('Comment on line 2');
    expect(toggleButton().getAttribute('data-review-comment-total')).toBe('0');
    expect(row(PATH).querySelector('[data-review-file-comment-count]')).toBeNull();
    expect(stored()).toEqual([]);
    expect(document.activeElement).toBe(lineButton('new:2'));
  });

  it('deleting another comment on the same line leaves the rest intact', async () => {
    await renderPanel();
    const a = await addComment('new:2', 'keep me');
    const b = await addComment('new:2', 'delete me');
    click(commentAction(b, 'delete'));
    await settle();
    click(commentAction(b, 'confirm-delete'));
    await settle();
    expect(articles().map((card) => card.getAttribute('data-review-comment-id'))).toEqual([a]);
    expect(lineButton('new:2').querySelector('[data-review-comment-count]')?.textContent).toBe('1');
    expect(stored().map((comment) => comment.body)).toEqual(['keep me']);
  });
});

// ---------------------------------------------------------------------------
// Send to chat + T49 selection quoting
// ---------------------------------------------------------------------------

describe('ReviewPanel — Send to chat + T49 selection quoting (T77)', () => {
  it('sends a comment to the chat pipeline as a Review comment · path:line quote', async () => {
    await renderPanel();
    const id = await addComment('new:2', 'Why this prefix?');
    click(commentAction(id, 'quote'));
    expect(onQuote).toHaveBeenCalledTimes(1);
    expect(onQuote).toHaveBeenCalledWith({
      role: 'review-comment',
      text: '  const prefix = "hello";\nComment: Why this prefix?',
      turnId: '',
      messageId: null,
      detail: 'src/app.ts:2',
    });

    // Old-side comment: line label carries `(old)` so the sent prompt is honest.
    const oldId = await addComment('old:2', 'removed too soon');
    click(commentAction(oldId, 'quote'));
    expect(onQuote).toHaveBeenLastCalledWith({
      role: 'review-comment',
      text: '  return "hi " + name;\nComment: removed too soon',
      turnId: '',
      messageId: null,
      detail: 'src/app.ts:2 (old)',
    });
    expect(onQuote).toHaveBeenCalledTimes(2);
  });

  it('keeps T49 diff-selection quoting working and never quotes the comment thread itself', async () => {
    await renderPanel();
    const id = await addComment('new:2', 'comment body is not a diff passage');
    const quoteAction = (): HTMLButtonElement => {
      const node = container.querySelector<HTMLButtonElement>('[data-testid="review-quote-action"]');
      if (node === null) throw new Error('Missing quote action');
      return node;
    };
    expect(quoteAction().disabled).toBe(true);

    // Selecting the comment body text is not a quotable diff selection.
    const commentBody = container.querySelector<HTMLElement>(
      `[data-review-comment-id="${id}"] .review-comment-body`,
    );
    if (commentBody?.firstChild == null) throw new Error('Missing comment body text node');
    selectTextNode(commentBody.firstChild);
    expect(quoteAction().disabled).toBe(true);
    window.getSelection()?.removeAllRanges();
    act(() => {
      document.dispatchEvent(new Event('selectionchange'));
    });

    // Selecting real diff text keeps its exact path and source location,
    // untouched by the comment thread below the line.
    const diffText = Array.from(container.querySelectorAll('.review-diff .diff-text')).find(
      (node) => node.textContent === '  return `${prefix} ${name}`;',
    );
    if (diffText == null) throw new Error('Missing diff text node');
    selectDiffLine(diffText);
    expect(quoteAction().disabled).toBe(false);
    click(quoteAction());
    expect(onQuote).toHaveBeenCalledTimes(1);
    expect(onQuote).toHaveBeenCalledWith({
      role: 'review',
      text: '  return `${prefix} ${name}`;',
      turnId: '',
      messageId: null,
      detail: 'src/app.ts:3 (new)',
    });
    expect(quoteAction().disabled).toBe(true);
  });
});

// ---------------------------------------------------------------------------
// Toggle + persistence + scoping
// ---------------------------------------------------------------------------

describe('ReviewPanel — return from a staged comment', () => {
  async function stage(): Promise<ReviewCommentRequest> {
    await renderPanel({ sessionCreatedAt: 1234 });
    const id = await addComment('new:2', 'Check this locally');
    click(commentAction(id, 'quote'));
    await settle();
    const target = reviewQuoteTarget(vi.mocked(onQuote).mock.calls[0][0]);
    if (!target) throw new Error('Staged comment lost its origin');
    click(row(GONE_FILE.path));
    await settle();
    return { target, valid: () => true, open: vi.fn(), finish: vi.fn() };
  }

  function selected() {
    return container.querySelector<HTMLElement>('.review-diff-pane')?.dataset.reviewPath;
  }

  it('focuses the exact note, enabling comments without reloading or starting an edit', async () => {
    const request = await stage();
    click(toggleButton());
    await rerender({ revealComment: request });
    expect(request.open).toHaveBeenCalledTimes(1);
    expect(request.finish).toHaveBeenCalledWith(undefined);
    expect(document.activeElement).toBe(articles()[0]);
    expect(articles()[0].getAttribute('data-review-comment-id')).toBe(request.target.comment.id);
    expect(composerEl()).toBeNull();
    expect(selected()).toBe(PATH);
    expect(reviewChanges).toHaveBeenCalledTimes(1);
    await rerender({ revealComment: null });
    click(row(GONE_FILE.path));
    await settle();
    expect(selected()).toBe(GONE_FILE.path);
  });

  it('does not move the selected file, an unsaved editor or a native diff selection on refusal', async () => {
    const request = await stage();
    await openComposer('old:1');
    typeInto(textarea(), 'Keep these changes');
    const field = textarea();
    await rerender({ revealComment: request });
    expect(textarea()).toBe(field);
    expect(field.value).toBe('Keep these changes');
    expect(document.activeElement).toBe(field);
    expect(selected()).toBe(GONE_FILE.path);
    expect(request.open).not.toHaveBeenCalled();
    await rerender({ revealComment: null });
    click(composerAction('cancel-composer'));
    await settle();
    selectDiffLine(container.querySelector('[data-review-anchor="old:1"] .diff-text')!);
    const selection = document.getSelection()?.toString();
    expect(selection).toBeTruthy();
    await rerender({ revealComment: request });
    expect(document.getSelection()?.toString()).toBe(selection);
    expect(selected()).toBe(GONE_FILE.path);
    expect(request.open).not.toHaveBeenCalled();
  });

  it.each(['session', 'creation', 'workspace', 'removed', 'replaced', 'future', 'late'])(
    'refuses a captured origin after a change to %s', async reason => {
      const request = await stage();
      if (reason === 'session') await rerender({ sessionId: SESSION_ID_2 });
      if (reason === 'creation') await rerender({ sessionCreatedAt: 1235 });
      if (reason === 'workspace') await rerender({ workspacePath: WORKSPACE_B });
      if (reason === 'removed') localStorage.removeItem(REVIEW_COMMENTS_STORAGE_KEY);
      if (reason === 'replaced' || reason === 'future') {
        localStorage.setItem(REVIEW_COMMENTS_STORAGE_KEY, JSON.stringify({
          version: reason === 'future' ? 7 : REVIEW_COMMENTS_VERSION,
          comments: [{ ...request.target.comment, body: 'Another window saved this' }],
        }));
      }
      if (reason === 'late') request.valid = () => false;
      const previous = selected();
      const before = document.activeElement;
      await rerender({ revealComment: request });
      expect(request.open).not.toHaveBeenCalled();
      expect(request.finish).toHaveBeenCalledTimes(1);
      expect(selected()).toBe(previous);
      expect(document.activeElement).toBe(before);
    },
  );

  it.each(['missing', 'ambiguous', 'changed', 'wrong-session', 'binary', 'truncated', 'branch', 'wrong-side', 'baseline'])(
    'does not open a closed dock or auto-select a fallback when a new review is %s', async reason => {
      const request = await stage();
      await rerender({ open: false });
      const file = { ...APP_FILE };
      if (reason === 'binary') file.binary = true;
      if (reason === 'truncated') file.truncated = true;
      if (reason === 'changed') file.diff = file.diff.replace('hello', 'updated');
      if (reason === 'wrong-side') file.diff = file.diff.replace('+  const prefix', '-  const prefix');
      const files = reason === 'missing' ? [OTHER_FILE] : [OTHER_FILE, file];
      if (reason === 'ambiguous') files.push({ ...file, path: PATH.toUpperCase() });
      vi.mocked(reviewChanges).mockResolvedValueOnce(makeReview(files, {
        ...(reason === 'wrong-session' ? { session_id: SESSION_ID_2 } : {}),
        ...(reason === 'branch' ? { current_branch: 'new-branch' } : {}),
        ...(reason === 'baseline' ? { baseline: null } : {}),
      }));
      await rerender({ revealComment: request });
      expect(request.open).not.toHaveBeenCalled();
      expect(request.finish).toHaveBeenCalledWith(expect.stringMatching(/changed/));
      expect(reviewChanges).toHaveBeenCalledTimes(2);
      expect(selected()).not.toBe(OTHER_FILE.path);
    },
  );

  it('never consumes a cancelled preflight after a later manual opening', async () => {
    const request = await stage();
    await rerender({ open: false });
    let finish!: (value: SessionReview) => void;
    vi.mocked(reviewChanges).mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
    await rerender({ revealComment: request });
    expect(reviewChanges).toHaveBeenCalledTimes(2);
    await rerender({ revealComment: null });
    vi.mocked(reviewChanges).mockResolvedValueOnce(makeReview([OTHER_FILE]));
    await rerender({ open: true });
    await act(async () => finish(REVIEW));
    expect(request.open).not.toHaveBeenCalled();
    expect(selected()).toBe(OTHER_FILE.path);
    expect(reviewChanges).toHaveBeenCalledTimes(3);
  });

  it('forgets an approved result if its reveal is withdrawn before the dock becomes visible', async () => {
    const request = await stage();
    await rerender({ open: false });
    await rerender({ revealComment: request });
    expect(request.open).toHaveBeenCalledTimes(1);
    await rerender({ revealComment: null });
    vi.mocked(reviewChanges).mockResolvedValueOnce(makeReview([OTHER_FILE]));
    await rerender({ open: true });
    expect(selected()).toBe(OTHER_FILE.path);
    expect(reviewChanges).toHaveBeenCalledTimes(3);
  });
});

describe('ReviewPanel — comments toggle, persistence, scoping (T77)', () => {
  it('hides and shows inline threads while keeping gutter markers and counts', async () => {
    await renderPanel();
    await addComment('new:2', 'hide me');
    const toggle = toggleButton();
    expect(toggle.getAttribute('aria-pressed')).toBe('true');

    click(toggle);
    await settle();
    expect(toggleButton().getAttribute('aria-label')).toBe('Show comments');
    expect(toggleButton().getAttribute('aria-pressed')).toBe('false');
    expect(
      container.querySelector('.review-panel')?.getAttribute('data-review-comments-shown'),
    ).toBe('false');
    expect(thread('new:2')).toBeNull();
    expect(articles()).toHaveLength(0);
    expect(lineButton('new:2').querySelector('[data-review-comment-count]')?.textContent).toBe('1');
    expect(toggleButton().getAttribute('data-review-comment-total')).toBe('1');

    // Clicking the gutter marker while hidden re-reveals comments and opens the composer.
    click(lineButton('new:2'));
    await settle();
    expect(toggleButton().getAttribute('aria-label')).toBe('Hide comments');
    expect(thread('new:2')).toBeTruthy();
    expect(articles()).toHaveLength(1);
    expect(composerEl()).not.toBeNull();
    // Toggling off while composing cancels the draft and hides the thread.
    typeInto(textarea(), 'unsaved draft');
    click(toggleButton());
    await settle();
    expect(composerEl()).toBeNull();
    expect(thread('new:2')).toBeNull();
    click(toggleButton());
    await settle();
    expect(thread('new:2')?.textContent).toContain('hide me');
  });

  it('persists comments across a full reload (fresh root) and a close/reopen', async () => {
    await renderPanel();
    const id = await addComment('new:2', 'survives reload');
    await addComment('old:2', 'old side survives');
    expect(articles()).toHaveLength(2);

    // Full reload: new root, new ReviewPanel state, same localStorage.
    await remount();
    const cards = articles();
    // DOM order follows the diff: the old-side thread (old:2) renders before new:2.
    expect(cards.map((card) => card.querySelector('.review-comment-body')?.textContent)).toEqual([
      'old side survives',
      'survives reload',
    ]);
    expect(cards[1].getAttribute('data-review-comment-id')).toBe(id);
    expect(thread('new:2')?.querySelector('.review-comment-body')?.textContent).toBe('survives reload');
    expect(lineButton('new:2').querySelector('[data-review-comment-count]')?.textContent).toBe('1');
    expect(lineButton('old:2').querySelector('[data-review-comment-count]')?.textContent).toBe('1');

    // Close + reopen keeps the in-memory + stored comments.
    await rerender({ open: false });
    await rerender({ open: true });
    expect(articles()).toHaveLength(2);
    expect(thread('new:2')?.textContent).toContain('survives reload');
  });

  it('isolates committed threads by base, current branch, whitespace and exact historical hunk', async () => {
    let branch = 'topic';
    let diff = APP_DIFF;
    vi.mocked(reviewChanges).mockImplementation(async (source = 'session', base, _id, whitespace = false) =>
      source !== 'committed' ? REVIEW : makeReview([{ ...APP_FILE, diff }], {
        source, baseline: null, is_git: true, base: base ?? 'main', current_branch: branch, bases: ['main', 'other'],
        ignore_whitespace: whitespace,
      }));
    await renderPanel();
    await addComment('new:2', 'workspace note');
    click(sourceTab('committed'));
    await settle();
    expect(articles()).toHaveLength(0);
    const id = await addComment('new:2', 'saved comparison note');
    expect(thread('new:2')?.textContent).toContain('saved comparison note');
    click(commentAction(id, 'reply'));
    await settle();
    typeInto(textarea(), 'comparison reply');
    click(composerAction('save-comment'));
    await settle();
    expect(stored().slice(1)).toMatchObject([0, 1].map(() => ({
      source: 'committed', committedBase: 'main', committedBranch: 'topic', committedWhitespace: false,
    })));
    const basePicker = async (name: string) => {
      const control = container.querySelector<HTMLSelectElement>('[data-testid="review-base-select"]')!;
      act(() => { control.value = name; control.dispatchEvent(new Event('change', { bubbles: true })); });
      await settle();
    };
    await basePicker('other');
    expect(articles()).toHaveLength(0);
    await basePicker('main');
    expect(articles()).toHaveLength(2);
    branch = 'other-topic';
    await rerender({ refreshKey: 1 });
    expect(articles()).toHaveLength(0);
    branch = 'topic';
    await rerender({ refreshKey: 2 });
    expect(thread('new:2')?.textContent).toContain('comparison reply');
    click(container.querySelector<HTMLInputElement>('[data-testid="review-ignore-whitespace"]')!);
    await settle();
    expect(articles()).toHaveLength(0);
    diff = APP_DIFF.replace('@@ -1,4 +1,5 @@', '@@ -1,4 +1,5 @@ other');
    click(container.querySelector<HTMLInputElement>('[data-testid="review-ignore-whitespace"]')!);
    await settle();
    expect(thread('new:2')).toBeNull();
    expect(container.querySelector('[data-review-comments-detached]')?.textContent).toContain('saved comparison note');
    click(sourceTab('session'));
    await settle();
    expect(articles()).toHaveLength(1);
    expect(thread('new:2')?.textContent).toContain('workspace note');
    expect(stored()).toHaveLength(3);
  });

  it('survives session switches and source switches; workspaces stay isolated', async () => {
    vi.mocked(reviewChanges).mockImplementation((source = 'session') => {
      if (source === 'uncommitted' || source === 'branch') {
        return Promise.resolve(
          makeReview([APP_FILE, GONE_FILE], whereSource(source, source === 'branch' ? 'main' : null, source)),
        );
      }
      return Promise.resolve(REVIEW);
    });
    await renderPanel();
    const id = await addComment('new:2', 'shared line note');

    // Session switch within the same workspace: the comment persists (workspace-scoped).
    await rerender({ sessionId: SESSION_ID_2 });
    expect(thread('new:2')?.textContent).toContain('shared line note');
    expect(toggleButton().getAttribute('data-review-comment-total')).toBe('1');

    // Source switch: Uncommitted shows the same real line → the comment still anchors.
    click(sourceTab('uncommitted'));
    await settle();
    expect(thread('new:2')?.textContent).toContain('shared line note');
    expect(
      container.querySelector(`[data-review-comment-id="${id}"]`)?.getAttribute('data-review-comment-status'),
    ).toBe('current');
    // Provenance stays the source it was written under.
    expect(stored()[0].source).toBe('session');
    expect(stored()[0].sessionId).toBe(SESSION_ID);

    // Branch source with the same diff → still anchored.
    click(sourceTab('branch'));
    await settle();
    expect(thread('new:2')?.textContent).toContain('shared line note');

    // Another workspace: the comment is filtered out (not shown, not counted).
    await rerender({ workspacePath: WORKSPACE_B });
    expect(thread('new:2')).toBeNull();
    expect(articles()).toHaveLength(0);
    expect(toggleButton().getAttribute('data-review-comment-total')).toBe('0');
    // Storage still holds the alpha comment untouched.
    expect(stored().map((comment) => comment.workspacePath)).toEqual([WORKSPACE_A]);

    // Adding in workspace B creates a separate comment; switching back restores alpha's.
    const betaId = await addComment('new:2', 'beta-only note');
    expect(stored().map((comment) => [comment.workspacePath, comment.body])).toEqual([
      [WORKSPACE_A, 'shared line note'],
      [WORKSPACE_B, 'beta-only note'],
    ]);
    await rerender({ workspacePath: WORKSPACE_A });
    expect(articles().map((card) => card.getAttribute('data-review-comment-id'))).toEqual([id]);
    expect(thread('new:2')?.textContent).toContain('shared line note');
    expect(thread('new:2')?.textContent).not.toContain('beta-only note');
    expect(stored().some((comment) => comment.id === betaId && comment.workspacePath === WORKSPACE_B)).toBe(true);
  });

  it('keeps comments counted when no source line is in view and restores them with the file', async () => {
    await renderPanel();
    await addComment('new:2', 'kept across clean source');
    // Uncommitted is clean: empty state names the saved comments.
    vi.mocked(reviewChanges).mockImplementation((source = 'session') =>
      Promise.resolve(
        source === 'uncommitted'
          ? makeReview([], { source: 'uncommitted', is_git: true, bases: ['main'], current_branch: 'feature' })
          : REVIEW,
      ),
    );
    click(sourceTab('uncommitted'));
    await settle();
    expect(container.querySelector('[data-review-empty="uncommitted"]')).toBeTruthy();
    const kept = container.querySelector('[data-review-comments-kept]');
    expect(kept?.textContent).toContain('1 comment saved locally for this workspace');
    expect(toggleButton().getAttribute('data-review-comment-total')).toBe('1');
    expect(stored()).toHaveLength(1);

    // Back to Session: the comment is inline again.
    click(sourceTab('session'));
    await settle();
    expect(thread('new:2')?.textContent).toContain('kept across clean source');

    // A source listing a different file still counts the workspace comment;
    // the unrelated file shows no inline comment and no detached section.
    vi.mocked(reviewChanges).mockImplementation((source = 'session') =>
      Promise.resolve(
        source === 'uncommitted'
          ? makeReview([OTHER_FILE], { source: 'uncommitted', is_git: true, bases: ['main'], current_branch: 'feature' })
          : REVIEW,
      ),
    );
    click(sourceTab('uncommitted'));
    await settle();
    expect(row('src/other.ts')).toBeTruthy();
    expect(articles()).toHaveLength(0);
    expect(container.querySelector('[data-review-comments-detached]')).toBeNull();
    expect(toggleButton().getAttribute('data-review-comment-total')).toBe('1');
    expect(row('src/other.ts').querySelector('[data-review-file-comment-count]')).toBeNull();
  });

  it('blocks a corrupt save, backs up with consent, then saves the original draft', async () => {
    localStorage.setItem(REVIEW_COMMENTS_STORAGE_KEY, '{broken json');
    await renderPanel();
    expect(articles()).toHaveLength(0);
    expect(toggleButton().getAttribute('data-review-comment-total')).toBe('0');
    await openComposer('new:2');
    typeInto(textarea(), 'fresh after corruption');
    click(composerAction('save-comment'));
    await settle();
    const draft = textarea();
    expect(draft.value).toBe('fresh after corruption');
    expect(localStorage.getItem(REVIEW_COMMENTS_STORAGE_KEY)).toBe('{broken json');
    expect(localStorage.getItem(REVIEW_BACKUP_KEY)).toBeNull();
    const warning = container.querySelector('[data-review-storage-warning]')!;
    expect(warning.textContent).toContain('unreadable');
    expect(warning.getAttribute('role')).toBe('alert');
    expect(articles()).toHaveLength(0);
    click(recoveryButton('Recover comments…'));
    expect(warning.textContent).toContain('all projects');
    expect(warning.textContent).toContain('start with no saved comments');
    expect(warning.textContent).not.toContain('{broken json');
    click(recoveryButton('Cancel recovery'));
    expect(localStorage.getItem(REVIEW_COMMENTS_STORAGE_KEY)).toBe('{broken json');
    expect(localStorage.getItem(REVIEW_BACKUP_KEY)).toBeNull();
    click(recoveryButton('Recover comments…'));
    click(recoveryButton('Back up and recover'));
    await settle();
    expect(textarea()).toBe(draft);
    expect(draft.value).toBe('fresh after corruption');
    expect(stored()).toEqual([]);
    expect(warning.getAttribute('role')).toBe('status');
    expect(warning.textContent).toContain('Retry your change');
    expect(JSON.parse(localStorage.getItem(REVIEW_BACKUP_KEY)!)).toEqual({
      version: 1, records: [{ key: REVIEW_COMMENTS_STORAGE_KEY, raw: '{broken json' }],
    });
    click(composerAction('save-comment'));
    await settle();
    expect(articles()).toHaveLength(1);
    expect(stored()).toHaveLength(1);
    expect(stored()[0].body).toBe('fresh after corruption');
    const raw = JSON.parse(localStorage.getItem(REVIEW_COMMENTS_STORAGE_KEY) ?? 'null');
    expect(raw.version).toBe(REVIEW_COMMENTS_VERSION);
  });

  it('shows a local-storage warning when a write fails but keeps the comment for the tab', async () => {
    await renderPanel();
    const spy = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => {
      throw new Error('quota exceeded');
    });
    const id = await addComment('new:2', 'not persisted');
    spy.mockRestore();
    expect(articles()).toHaveLength(1);
    expect(articles()[0].getAttribute('data-review-comment-id')).toBe(id);
    expect(container.querySelector('[data-review-storage-warning]')?.textContent).toContain(
      REVIEW_COMMENT_ERRORS.storage,
    );
    expect(stored()).toEqual([]);
  });
});

// ---------------------------------------------------------------------------
// Outdated / moved / detached after a diff refresh
// ---------------------------------------------------------------------------

describe('ReviewPanel — outdated comments after a diff change (T77)', () => {
  it('flags a same-line text change as changed and keeps the comment on that row', async () => {
    await renderPanel();
    const id = await addComment('new:2', 'why hello?');
    const changedDiff = APP_DIFF.replace('  const prefix = "hello";', '  const prefix = "howdy";');
    vi.mocked(reviewChanges).mockResolvedValue(
      makeReview([{ ...APP_FILE, diff: changedDiff }, GONE_FILE]),
    );
    click(container.querySelector<HTMLButtonElement>('button[aria-label="Refresh changes"]')!);
    await settle();
    const card = container.querySelector<HTMLElement>(`[data-review-comment-id="${id}"]`);
    expect(card?.getAttribute('data-review-comment-status')).toBe('changed');
    expect(card?.querySelector('[data-review-comment-outdated="changed"]')?.textContent).toContain(
      'Line changed since this comment',
    );
    expect(card?.closest('[data-review-comment-thread="new:2"]')).toBeTruthy();
    expect(thread('new:2')?.querySelector('.review-comment-body')?.textContent).toBe('why hello?');
    // Still counted and persisted; editing keeps the original anchor data.
    expect(toggleButton().getAttribute('data-review-comment-total')).toBe('1');
    expect(stored()[0]).toMatchObject({ line: 2, lineText: '  const prefix = "hello";' });
  });

  it('relocates a moved line (same text elsewhere) and flags it with the old line number', async () => {
    await renderPanel();
    // Comment on the `done` context line (new:5) in the original diff.
    const id = await addComment('new:5', 'note on done');
    const movedDiff = [
      '--- a/src/app.ts',
      '+++ b/src/app.ts',
      '@@ -1,3 +1,4 @@',
      ' export function greet(name: string) {',
      '-  return "hi " + name;',
      '+  const prefix = "hello";',
      '+  return `${prefix} ${name}`;',
      ' export const done = true;',
      '',
    ].join('\n');
    vi.mocked(reviewChanges).mockResolvedValue(
      makeReview([{ ...APP_FILE, diff: movedDiff }, GONE_FILE]),
    );
    click(container.querySelector<HTMLButtonElement>('button[aria-label="Refresh changes"]')!);
    await settle();
    const card = container.querySelector<HTMLElement>(`[data-review-comment-id="${id}"]`);
    expect(card?.getAttribute('data-review-comment-status')).toBe('moved');
    expect(card?.closest('[data-review-comment-thread="new:4"]')).toBeTruthy();
    expect(card?.querySelector('[data-review-comment-outdated="moved"]')?.textContent).toContain(
      'Moved from line 5',
    );
    // Comment marker moved with the line.
    expect(container.querySelector('[data-review-comment-button="new:5"]')).toBeNull();
    expect(lineButton('new:4').querySelector('[data-review-comment-count]')?.textContent).toBe('1');
    expect(stored()[0]).toMatchObject({ line: 5, lineText: 'export const done = true;' });
  });

  it('lists comments for a missing line as detached, with edit / delete / send still working', async () => {
    await renderPanel();
    const id = await addComment('new:5', 'note on done');
    const droppedDiff = [
      '--- a/src/app.ts',
      '+++ b/src/app.ts',
      '@@ -1,3 +1,4 @@',
      ' export function greet(name: string) {',
      '-  return "hi " + name;',
      '+  const prefix = "hello";',
      '+  return `${prefix} ${name}`;',
      ' }',
      '',
    ].join('\n');
    vi.mocked(reviewChanges).mockResolvedValue(
      makeReview([{ ...APP_FILE, diff: droppedDiff }, GONE_FILE]),
    );
    click(container.querySelector<HTMLButtonElement>('button[aria-label="Refresh changes"]')!);
    await settle();
    // No inline thread for new:5 (that row is gone), no marker.
    expect(thread('new:5')).toBeNull();
    expect(container.querySelector('[data-review-comment-button="new:5"]')).toBeNull();
    // Listed in the detached section instead.
    const detached = container.querySelector<HTMLElement>('[data-review-comments-detached]');
    expect(detached?.textContent).toContain('1 comment isn’t on a line in this diff');
    const card = detached?.querySelector<HTMLElement>(`[data-review-comment-id="${id}"]`);
    expect(card?.getAttribute('data-review-comment-status')).toBe('detached');
    expect(card?.querySelector('[data-review-comment-outdated="detached"]')?.textContent).toContain(
      'Not shown in this diff',
    );
    expect(card?.querySelector('.review-comment-body')?.textContent).toBe('note on done');
    // Still counted on the toolbar + file row and in storage.
    expect(toggleButton().getAttribute('data-review-comment-total')).toBe('1');
    expect(toggleButton().textContent).toContain('1');
    expect(
      row(PATH).querySelector('[data-review-file-comment-count]')?.getAttribute('data-review-file-comment-count'),
    ).toBe('1');
    expect(stored()).toHaveLength(1);

    // Editing a detached comment opens the composer inside its detached card.
    click(commentAction(id, 'edit'));
    await settle();
    expect(composerEl()?.getAttribute('data-review-composer')).toBe(`detached:${id}`);
    expect(composerEl()?.closest('[data-review-comments-detached]')).toBeTruthy();
    expect(textarea().value).toBe('note on done');
    typeInto(textarea(), 'note on done (edited detached)');
    click(composerAction('save-comment'));
    await settle();
    expect(
      container.querySelector(`[data-review-comments-detached] [data-review-comment-id="${id}"] .review-comment-body`)?.textContent,
    ).toBe('note on done (edited detached)');
    expect(stored()[0].body).toBe('note on done (edited detached)');

    // Send to chat still carries the original path:line detail.
    click(commentAction(id, 'quote'));
    expect(onQuote).toHaveBeenLastCalledWith({
      role: 'review-comment',
      text: 'export const done = true;\nComment: note on done (edited detached)',
      turnId: '',
      messageId: null,
      detail: 'src/app.ts:5',
    });

    // Delete from the detached section (confirm inline) removes it and the section.
    click(commentAction(id, 'delete'));
    await settle();
    click(commentAction(id, 'confirm-delete'));
    await settle();
    expect(container.querySelector('[data-review-comments-detached]')).toBeNull();
    expect(stored()).toEqual([]);
    expect(toggleButton().getAttribute('data-review-comment-total')).toBe('0');
  });
});

/** Build a source-flavoured review payload with a base label. */
function whereSource(
  source: 'session' | 'uncommitted' | 'branch' | 'committed',
  base: string | null,
  label: string,
): Partial<SessionReview> {
  return {
    source,
    base,
    label,
    is_git: true,
    bases: ['main'],
    current_branch: 'feature',
  };
}

describe('review comments from other windows', () => {
  function external(rows: ReturnType<typeof stored>) {
    const oldValue = localStorage.getItem(REVIEW_COMMENTS_STORAGE_KEY);
    const newValue = JSON.stringify({ version: REVIEW_COMMENTS_VERSION, comments: rows });
    localStorage.setItem(REVIEW_COMMENTS_STORAGE_KEY, newValue);
    act(() => {
      window.dispatchEvent(new StorageEvent('storage', {
        key: REVIEW_COMMENTS_STORAGE_KEY, newValue, oldValue, storageArea: localStorage,
      }));
    });
  }

  it('synchronizes an idle panel and removes a deleted thread without reviving it during another add', async () => {
    await renderPanel();
    await addComment('new:2', 'before');
    const first = stored()[0]!;
    external([{ ...first, body: 'other edit' }]);
    expect(articles()[0]!.textContent).toContain('other edit');
    external([]);
    expect(articles()).toHaveLength(0);
    await addComment('new:3', 'fresh');
    expect(stored().map(row => row.body)).toEqual(['fresh']);
  });

  it('keeps an unsaved edit intact after a conflicting write, then shows the latest value on cancel', async () => {
    await renderPanel();
    const id = await addComment('new:2', 'before');
    click(commentAction(id, 'edit'));
    typeInto(textarea(), 'my edit');
    const input = textarea();
    input.setSelectionRange(1, 4);
    external([{ ...stored()[0]!, body: 'another edit' }]);
    click(composerAction('save-comment'));
    await settle();
    expect(container.querySelector('[data-review-storage-warning]')?.textContent).toContain('changed in another window');
    expect(textarea()).toBe(input);
    expect([input.value, input.selectionStart, input.selectionEnd]).toEqual(['my edit', 1, 4]);
    expect(stored().map(row => row.body)).toEqual(['another edit']);
    click(composerAction('cancel-composer'));
    await settle();
    expect(articles()[0]!.textContent).toContain('another edit');
  });

  it('keeps undo through unrelated writes but retires it on a changed thread even if later reverted', async () => {
    await renderPanel();
    const id = await addComment('new:2', 'mine');
    await addComment('new:3', 'other');
    const [mine, other] = stored();
    click(commentAction(id, 'edit'));
    typeInto(textarea(), 'draft');
    click(composerAction('cancel-composer'));
    external([mine!, { ...other!, body: 'different' }]);
    await settle();
    const prior = undoDraft()!;
    expect(prior).toBeTruthy();
    external([mine!, other!, { ...mine!, id: 'new-reply', parentId: id, body: 'reply' }]);
    await settle();
    expect(undoDraft()).toBeNull();
    external([mine!, other!]);
    await settle();
    click(prior);
    expect(undoDraft()).toBeNull();
    expect(composerEl()).toBeNull();
    expect(stored()[0]!.body).toBe('mine');
  });

  it('matches imported ids literally when returning focus to an updated card', async () => {
    await renderPanel();
    await addComment('new:2', 'first');
    const first = stored()[0]!;
    external([first, { ...first, id: 'id"] [data-x="', body: 'second', createdAt: first.createdAt + 1 }]);
    const button = (name: string) =>
      articles()[1]!.querySelector<HTMLButtonElement>('[data-review-comment-action="' + name + '"]')!;
    click(button('delete'));
    click(button('cancel-delete'));
    expect(document.activeElement).toBe(button('delete'));
    expect(stored()).toHaveLength(2);
  });

  it('checks the displayed thread before deleting and cannot cascade over a new reply', async () => {
    await renderPanel();
    const id = await addComment('new:2', 'root');
    click(commentAction(id, 'delete'));
    const first = stored()[0]!;
    const reply = { ...first, parentId: first.id, id: 'reply', body: 'incoming', createdAt: first.createdAt + 1 };
    external([first, reply]);
    click(commentAction(id, 'confirm-delete'));
    expect(container.querySelector('[data-review-storage-warning]')?.textContent).toContain('changed in another window');
    expect(stored()).toHaveLength(2);
    click(commentAction(id, 'cancel-delete'));
    await settle();
    expect(container.textContent).toContain('incoming');
  });

  it('merges newly persisted rows while another draft is open, including other workspaces', async () => {
    await renderPanel();
    await addComment('new:2', 'first');
    await openComposer('new:3');
    typeInto(textarea(), 'here');
    const first = stored()[0]!;
    external([{ ...first, body: 'latest' }, { ...first, id: 'elsewhere', workspacePath: WORKSPACE_B, body: 'private' }]);
    click(composerAction('save-comment'));
    await settle();
    expect(stored().map(item => item.body).sort()).toEqual(['here', 'latest', 'private']);
    expect(container.textContent).toContain('latest');
    expect(container.textContent).not.toContain('private');
  });

  it('leaves unreadable records and a new draft untouched instead of replacing them', async () => {
    await renderPanel();
    await openComposer('new:2');
    typeInto(textarea(), 'new thought');
    const future = '{"version":18,"comments":[]}';
    localStorage.setItem(REVIEW_COMMENTS_STORAGE_KEY, future);
    click(composerAction('save-comment'));
    expect(textarea().value).toBe('new thought');
    expect(container.querySelector('[data-review-storage-warning]')?.textContent).toContain('No changes were written');
    expect(localStorage.getItem(REVIEW_COMMENTS_STORAGE_KEY)).toBe(future);
  });

  it.each(['editing', 'closing', 'workspace'])('retires an unacquired lock after %s', async change => {
    let signal!: AbortSignal;
    let finish!: () => void;
    const request = vi.fn((_key: string, options: { signal: AbortSignal }) => {
      signal = options.signal;
      return new Promise<void>(resolve => { finish = resolve; });
    });
    const original = Object.getOwnPropertyDescriptor(navigator, 'locks');
    Object.defineProperty(navigator, 'locks', { configurable: true, value: { request } });
    try {
      await renderPanel();
      await openComposer('new:2');
      typeInto(textarea(), 'keep this');
      click(composerAction('save-comment'));
      click(composerAction('save-comment'));
      expect(request).toHaveBeenCalledOnce();
      expect(signal.aborted).toBe(false);
      if (change === 'editing') typeInto(textarea(), 'keep this too');
      else if (change === 'closing') await rerender({ open: false });
      else await rerender({ workspacePath: WORKSPACE_B });
      expect(signal.aborted).toBe(true);
      await act(async () => finish());
      expect(stored()).toEqual([]);
      if (change === 'editing') expect(textarea().value).toBe('keep this too');
    } finally {
      if (original) Object.defineProperty(navigator, 'locks', original);
      else Reflect.deleteProperty(navigator, 'locks');
    }
  });
});

function undoDraft(): HTMLButtonElement | null {
  return container.querySelector('[data-review-discarded] button');
}

describe('ReviewPanel — recover a discarded draft', () => {
  it('returns focus, the exact text and a backward selection to the original old side only on Undo', async () => {
    await renderPanel({ expanded: true });
    await openComposer('old:2');
    const text = '  🪴 older line\nkeep this  ';
    typeInto(textarea(), text);
    textarea().setSelectionRange(2, 9, 'backward');
    pressKey(textarea(), 'Escape', { isComposing: true });
    pressKey(textarea(), 'Escape', { keyCode: 229 });
    pressKey(textarea(), 'Escape', { repeat: true });
    expect(textarea().value).toBe(text);
    pressKey(textarea(), 'Escape');
    await settle();
    expect(document.activeElement).toBe(lineButton('old:2'));
    pressKey(lineButton('old:2'), 'Escape', { repeat: true });
    expect(onClose).not.toHaveBeenCalled();
    expect(composerEl()).toBeNull();
    expect(stored()).toEqual([]);
    expect(JSON.stringify(localStorage)).not.toContain('older line');
    const undo = undoDraft()!;
    expect(undo.getAttribute('aria-label')).toBe('Undo discarded comment');
    expect(undo.closest('[role="status"]')?.textContent).toContain('Comment draft discarded');
    expect(undo.closest('[role="status"]')?.textContent).not.toContain('older line');
    click(undo);
    await settle();
    expect(undoDraft()).toBeNull();
    expect(document.activeElement).toBe(textarea());
    expect(composerEl()?.getAttribute('data-review-composer')).toBe('old:2');
    const input = textarea();
    expect([input.value, input.selectionStart, input.selectionEnd, input.selectionDirection])
      .toEqual([text, 2, 9, 'backward']);
    expect(stored()).toEqual([]);
    click(composerAction('save-comment'));
    await settle();
    expect(stored()).toMatchObject([{ side: 'old', line: 2, body: text.trim() }]);
    expect(undoDraft()).toBeNull();
  });

  it('keeps a changed editor through a gutter, thread, collapse, source or refresh action', async () => {
    vi.mocked(reviewChanges).mockResolvedValue(makeReview(undefined, whereSource('session', null, 'Session')));
    await renderPanel();
    const id = await addComment('new:3', 'original');
    await openComposer('new:2');
    const input = textarea();
    typeInto(input, 'my note');
    input.setSelectionRange(1, 3);
    for (const target of [
      lineButton('new:3'), lineButton('old:2'), commentAction(id, 'edit'),
      commentAction(id, 'reply'), commentAction(id, 'delete'), sourceTab('uncommitted'),
      container.querySelector<HTMLButtonElement>('[data-testid="review-collapse-all"]')!,
      container.querySelector<HTMLButtonElement>('[data-testid="review-collapse-file"]')!,
      container.querySelector<HTMLButtonElement>('[aria-label="Refresh changes"]')!,
    ]) {
      expect(target.disabled).toBe(false);
      click(target);
      await settle();
      expect(textarea()).toBe(input);
      expect([input.value, input.selectionStart, input.selectionEnd]).toEqual(['my note', 1, 3]);
      expect(document.activeElement).toBe(input);
      expect(undoDraft()).toBeNull();
      expect(container.querySelector('[data-review-comment-confirm]')).toBeNull();
    }
    expect(reviewChanges).toHaveBeenCalledTimes(1);
    click(toggleButton());
    await settle();
    expect(composerEl()).toBeNull();
    expect(toggleButton().getAttribute('aria-pressed')).toBe('false');
    click(undoDraft()!);
    await settle();
    expect(toggleButton().getAttribute('aria-pressed')).toBe('true');
    expect(textarea().value).toBe('my note');
    expect(stored().map(comment => comment.body)).toEqual(['original']);
  });

  it('keeps a branch draft on whitespace or base switch and allows both inputs after cancellation', async () => {
    vi.mocked(reviewChanges).mockImplementation(async (source = 'session') =>
      makeReview(undefined, whereSource(source, 'main', 'diff')));
    await renderPanel();
    click(sourceTab('branch'));
    await settle();
    await openComposer('new:3');
    typeInto(textarea(), 'do not replace');
    const base = container.querySelector<HTMLSelectElement>('[data-testid="review-base-select"]')!;
    const ignore = container.querySelector<HTMLInputElement>('[data-testid="review-ignore-whitespace"]')!;
    expect(base.disabled).toBe(true);
    expect(ignore.disabled).toBe(false);
    click(ignore);
    await settle();
    expect(ignore.checked).toBe(false);
    expect(textarea().value).toBe('do not replace');
    click(composerAction('cancel-composer'));
    expect(undoDraft()).not.toBeNull();
    expect(base.disabled).toBe(false);
    click(ignore);
    await settle();
    expect(ignore.checked).toBe(true);
    expect(undoDraft()).toBeNull();
  });

  it('waits for a draft before coalescing turn refreshes and never reuses a replaced anchor', async () => {
    await renderPanel();
    await openComposer('new:2');
    const input = textarea();
    typeInto(input, 'This was hello');
    const replacement = { ...APP_FILE, diff: APP_DIFF.replace('hello', 'goodbye') };
    vi.mocked(reviewChanges).mockResolvedValue(makeReview([replacement]));
    await rerender({ refreshKey: 1 });
    await rerender({ refreshKey: 2 });
    expect(container.textContent).toContain('Review will refresh');
    expect(reviewChanges).toHaveBeenCalledTimes(1);
    expect(textarea()).toBe(input);
    expect(input.value).toBe('This was hello');
    click(composerAction('save-comment'));
    await settle();
    expect(reviewChanges).toHaveBeenCalledTimes(2);
    expect(composerEl()).toBeNull();
    expect(stored()[0]!.lineText).toContain('hello');
    expect(thread('new:2')?.querySelector('[data-review-comment-status]')?.getAttribute('data-review-comment-status'))
      .toBe('changed');
    expect(container.textContent).not.toContain('Review will refresh');
    expect(undoDraft()).toBeNull();
  });

  it('never offers an unchanged edit or a blank draft, and supersedes an old Undo on a new editor', async () => {
    await renderPanel();
    const id = await addComment('new:2', 'existing');
    click(commentAction(id, 'edit'));
    click(composerAction('cancel-composer'));
    expect(undoDraft()).toBeNull();
    await openComposer('new:2');
    typeInto(textarea(), '   ');
    pressKey(textarea(), 'Escape');
    expect(undoDraft()).toBeNull();
    click(commentAction(id, 'edit'));
    typeInto(textarea(), 'unpublished');
    click(composerAction('cancel-composer'));
    const previous = undoDraft()!;
    expect(previous).toBeTruthy();
    await openComposer('new:3');
    typeInto(textarea(), 'another');
    expect(undoDraft()).toBeNull();
    click(previous);
    expect(textarea().value).toBe('another');
    expect(stored()[0]!.body).toBe('existing');
  });

  it('can restore detached edits while code is collapsed and never leaves an invisible pristine editor', async () => {
    await renderPanel();
    const id = await addComment('new:5', 'original');
    await openComposer('new:2');
    const collapse = () => click(container.querySelector<HTMLButtonElement>('[data-testid="review-collapse-file"]')!);
    collapse();
    collapse();
    expect(composerEl()).toBeNull();
    expect(undoDraft()).toBeNull();
    vi.mocked(reviewChanges).mockResolvedValue(makeReview([{ ...APP_FILE, diff: APP_DIFF
      .replace('@@ -1,4 +1,5 @@', '@@ -1,3 +1,4 @@').replace(' export const done = true;\n', '') }]));
    await rerender({ refreshKey: 1 });
    collapse();
    click(commentAction(id, 'edit'));
    typeInto(textarea(), 'detached');
    click(composerAction('cancel-composer'));
    click(undoDraft()!);
    await settle();
    expect(textarea().value).toBe('detached');
    expect(document.activeElement).toBe(textarea());
    expect(composerEl()?.getAttribute('data-review-composer')).toBe('detached:' + id);
    expect(stored()[0]!.body).toBe('original');
  });

  it('expires even when the cleanup timer is delayed', async () => {
    await renderPanel();
    vi.useFakeTimers();
    try {
      await openComposer('new:2');
      typeInto(textarea(), 'unsaved');
      pressKey(textarea(), 'Escape');
      expect(undoDraft()).not.toBeNull();
      act(() => { vi.advanceTimersByTime(20_000); });
      expect(undoDraft()).toBeNull();
      await openComposer('new:2');
      typeInto(textarea(), 'expired');
      pressKey(textarea(), 'Escape');
      vi.setSystemTime(Date.now() + 21_000);
      click(undoDraft()!);
      expect(undoDraft()).toBeNull();
      expect(composerEl()).toBeNull();
      expect(stored()).toEqual([]);
    } finally {
      vi.useRealTimers();
    }
  });

  it.each(['session', 'workspace', 'file', 'close', 'source', 'review'] as const)(
    'retires Undo across a %s change, including away and back',
    async change => {
      await renderPanel();
      await openComposer('new:2');
      typeInto(textarea(), 'never revive me');
      pressKey(textarea(), 'Escape');
      const old = undoDraft()!;
      expect(old).toBeTruthy();
      if (change === 'file') {
        click(row(GONE_FILE.path));
        await settle();
        click(row(PATH));
      } else if (change === 'source') {
        click(sourceTab('uncommitted'));
        await settle();
        click(sourceTab('session'));
      } else {
        if (change === 'workspace') await rerender({ workspacePath: WORKSPACE_B });
        if (change === 'session') await rerender({ sessionId: SESSION_ID_2 });
        if (change === 'close') await rerender({ open: false });
        if (change === 'review') await rerender({ refreshKey: 1 });
        await rerender(baseProps());
      }
      await settle();
      expect(undoDraft()).toBeNull();
      click(old);
      expect(composerEl()).toBeNull();
      await openComposer('new:2');
      expect(textarea().value).toBe('');
      expect(stored()).toEqual([]);
    },
  );
});

describe('ReviewPanel range comments', () => {
  const rows = (kind: 'active' | 'saved') => Array.from(
    container.querySelectorAll<HTMLElement>(`[data-review-range="${kind}"]`), row => row.dataset.reviewAnchor,
  );
  function extend(key: string) {
    act(() => {
      lineButton(key).dispatchEvent(new MouseEvent('click', { bubbles: true, shiftKey: true }));
    });
  }

  it('extends around the initial row, preserves the editor and selection, and undoes a discarded range', async () => {
    await renderPanel();
    await openComposer('new:4');
    const input = textarea();
    typeInto(input, 'review this block');
    input.setSelectionRange(1, 7, 'backward');
    extend('new:2');
    expect(textarea()).toBe(input);
    expect(input.getAttribute('aria-label')).toBe('Comment on src/app.ts:2–4');
    expect(composerEl()?.getAttribute('data-review-composer')).toBe('new:4');
    expect(rows('active')).toEqual(['new:2', 'new:3', 'new:4']);
    expect([input.selectionStart, input.selectionEnd, input.selectionDirection]).toEqual([1, 7, 'backward']);
    expect(lineButton('new:3').getAttribute('aria-description')).toContain('In selected range');
    expect(lineButton('new:3').getAttribute('aria-keyshortcuts')).toBe('Shift+Enter Shift+Space');
    pressKey(lineButton('new:5'), 'Enter', { shiftKey: true });
    expect(rows('active')).toEqual(['new:4', 'new:5']);
    pressKey(lineButton('new:3'), ' ', { shiftKey: true });
    expect(rows('active')).toEqual(['new:3', 'new:4']);
    expect(input.value).toBe('review this block');
    expect(document.activeElement).toBe(input);
    pressKey(input, 'Escape');
    await settle();
    expect(rows('active')).toEqual([]);
    expect(document.activeElement).toBe(lineButton('new:4'));
    expect(stored()).toEqual([]);
    click(undoDraft()!);
    await settle();
    expect(rows('active')).toEqual(['new:3', 'new:4']);
    const restored = textarea();
    expect([restored.value, restored.selectionStart, restored.selectionEnd, restored.selectionDirection])
      .toEqual(['review this block', 1, 7, 'backward']);
    click(composerAction('save-comment'));
    await settle();
    expect(rows('active')).toEqual([]);
    expect(rows('saved')).toEqual(['new:3', 'new:4']);
    expect(articles()).toHaveLength(1);
    expect(thread('new:3')?.textContent).toContain('src/app.ts:3–4');
    expect(thread('new:4')).toBeNull();
    expect(document.activeElement).toBe(lineButton('new:3'));
    click(toggleButton());
    expect(rows('saved')).toEqual([]);
    await remount();
    expect(rows('saved')).toEqual(['new:3', 'new:4']);
    expect(articles()).toHaveLength(1);
  });

  it('rejects cross-side, discontiguous, IME and repeated extensions without consuming text', async () => {
    await renderPanel();
    await openComposer('new:2');
    const input = textarea();
    typeInto(input, 'intact');
    extend('new:4');
    for (const invalid of ['old:2', 'new:1']) {
      extend(invalid);
      expect(composerEl()?.querySelector('[role="status"]')?.textContent).toContain('same side');
      expect(rows('active')).toEqual(['new:2', 'new:3', 'new:4']);
      expect(textarea()).toBe(input);
    }
    for (const init of [{ isComposing: true }, { repeat: true }, { keyCode: 229 }]) {
      pressKey(lineButton('new:3'), 'Enter', { shiftKey: true, ...init });
      expect(rows('active')).toEqual(['new:2', 'new:3', 'new:4']);
    }
    click(row(GONE_FILE.path));
    click(sourceTab('branch'));
    expect(textarea()).toBe(input);
    expect(input.value).toBe('intact');
    extend('new:2');
    expect(rows('active')).toEqual([]);
    expect(input.getAttribute('aria-label')).toBe('Comment on src/app.ts:2');
    expect(composerEl()?.querySelector('.review-comment-range-hint')).toBeNull();
    click(composerAction('save-comment'));
    await settle();
    expect(stored()[0]).not.toHaveProperty('endLine');
  });

  it('quotes removed lines in order and keeps a saved range fixed while editing', async () => {
    await renderPanel();
    click(row(GONE_FILE.path));
    await openComposer('old:2');
    extend('old:1');
    typeInto(textarea(), 'restore both');
    click(composerAction('save-comment'));
    await settle();
    const [note] = stored();
    expect(note).toMatchObject({
      side: 'old', line: 1, endLine: 2, lineText: 'const gone = 1;\nconst goneToo = 2;',
    });
    click(commentAction(note.id, 'quote'));
    expect(onQuote).toHaveBeenCalledWith({
      role: 'review-comment', text: note.lineText + '\nComment: restore both',
      turnId: '', messageId: null, detail: 'src/gone.ts:1–2 (old)',
    });
    click(commentAction(note.id, 'edit'));
    typeInto(textarea(), 'restore these');
    extend('old:2');
    expect(textarea().getAttribute('aria-label')).toContain('src/gone.ts:1–2 (old)');
    expect(composerEl()?.textContent).toContain('Only new comments');
    click(composerAction('save-comment'));
    await settle();
    expect(stored()[0]).toMatchObject({ body: 'restore these', endLine: 2, lineText: note.lineText });
  });

  it('keeps exact stored code after an interior edit and detaches on a different source', async () => {
    await renderPanel();
    await openComposer('new:2');
    extend('new:4');
    typeInto(textarea(), 'original');
    click(composerAction('save-comment'));
    await settle();
    const [note] = stored();
    vi.mocked(reviewChanges).mockResolvedValue(makeReview([{ ...APP_FILE, diff: APP_DIFF.replace('return `', 'return changed `') }]));
    await rerender({ refreshKey: 9 });
    expect(rows('saved')).toEqual([]);
    expect(articles()[0].dataset.reviewCommentStatus).toBe('changed');
    expect(articles()[0].textContent).toContain('Range changed');
    click(commentAction(note.id, 'quote'));
    expect(onQuote).toHaveBeenCalledWith(expect.objectContaining({ text: note.lineText + '\nComment: original' }));
    vi.mocked(reviewChanges).mockResolvedValue(REVIEW);
    click(sourceTab('uncommitted'));
    await settle();
    expect(articles()[0].dataset.reviewCommentStatus).toBe('detached');
    expect(rows('saved')).toEqual([]);
    expect(stored()).toEqual([note]);
  });

  it.each([
    [{ ...APP_FILE, truncated: true }, 'truncated'],
    [{ ...APP_FILE, diff: APP_DIFF.replace('const prefix', 'x'.repeat(510)) }, '400 characters'],
  ] as const)('refuses partial excerpts on %s', async (file, warning) => {
    vi.mocked(reviewChanges).mockResolvedValue(makeReview([file]));
    await renderPanel();
    await openComposer('new:2');
    extend('new:3');
    expect(rows('active')).toEqual([]);
    expect(composerEl()?.querySelector('.review-comment-range-hint')?.textContent).toContain(warning);
    expect(textarea().getAttribute('aria-label')).toBe('Comment on src/app.ts:2');
    expect(stored()).toEqual([]);
  });
});

describe('Review recovery safeguards', () => {
  const warning = () => container.querySelector<HTMLElement>('[data-review-storage-warning]')!;
  const corrupt = '{broken again\r\n\0👋\ud800';
  async function pending() {
    localStorage.setItem(REVIEW_COMMENTS_STORAGE_KEY, corrupt);
    await renderPanel();
    await openComposer('new:2');
    pressKey(lineButton('new:3'), 'Enter', { shiftKey: true });
    typeInto(textarea(), 'preserve my range');
    textarea().setSelectionRange(1, 4, 'backward');
    click(composerAction('save-comment'));
    click(recoveryButton('Recover comments…'));
    await settle();
    return textarea();
  }

  it('keeps the same editor through cancellation, blocked backups and manual retry', async () => {
    const input = await pending();
    const confirm = recoveryButton('Back up and recover');
    pressKey(confirm, 'Escape');
    expect(document.activeElement).toBe(recoveryButton('Recover comments…'));
    expect(textarea()).toBe(input);
    expect(localStorage.getItem(REVIEW_BACKUP_KEY)).toBeNull();
    click(recoveryButton('Recover comments…'));
    const deny = vi.spyOn(Storage.prototype, 'setItem').mockImplementationOnce(() => {
      throw new Error('quota');
    });
    try {
      click(recoveryButton('Back up and recover'));
      await settle();
      expect(warning().textContent).toContain('Could not verify');
      expect(localStorage.getItem(REVIEW_COMMENTS_STORAGE_KEY)).toBe(corrupt);
      expect(localStorage.getItem(REVIEW_BACKUP_KEY)).toBeNull();
      expect(textarea()).toBe(input);
      expect([input.value, input.selectionStart, input.selectionEnd, input.selectionDirection])
        .toEqual(['preserve my range', 1, 4, 'backward']);
    } finally {
      deny.mockRestore();
    }
    click(recoveryButton('Recover comments…'));
    click(recoveryButton('Back up and recover'));
    click(composerAction('save-comment'));
    await settle();
    expect(stored()[0]).toMatchObject({ line: 2, endLine: 3, body: 'preserve my range' });
    await remount();
    expect(container.textContent).not.toContain('broken again');
    expect(container.querySelector('.review-backup summary')?.textContent).toContain('Saved comment backup');
    expect(container.querySelector('.review-backup')?.textContent).toContain('private code');
    expect(JSON.parse(localStorage.getItem(REVIEW_BACKUP_KEY)!).records[0].raw).toBe(corrupt);
  });

  it('refuses a late confirmation after a different writer saves even without a storage event', async () => {
    const input = await pending();
    const raw = '{"version":2,"comments":[],"revision":"rc-other"}';
    localStorage.setItem(REVIEW_COMMENTS_STORAGE_KEY, raw);
    click(recoveryButton('Back up and recover'));
    await settle();
    expect(warning().textContent).toContain('changed in another window');
    expect(localStorage.getItem(REVIEW_COMMENTS_STORAGE_KEY)).toBe(raw);
    expect(localStorage.getItem(REVIEW_BACKUP_KEY)).toBeNull();
    expect(textarea()).toBe(input);
    expect(input.value).toBe('preserve my range');
  });

  it.each(['storage', 'edit', 'project'])('invalidates confirmation after a %s change', async kind => {
    const input = await pending();
    const stale = recoveryButton('Back up and recover');
    if (kind === 'storage') {
      act(() => { window.dispatchEvent(new StorageEvent('storage', { key: REVIEW_COMMENTS_STORAGE_KEY })); });
    } else if (kind === 'edit') {
      typeInto(input, 'newer draft');
    } else {
      await rerender({ workspacePath: WORKSPACE_B });
    }
    expect(stale.isConnected).toBe(false);
    click(stale);
    expect(localStorage.getItem(REVIEW_COMMENTS_STORAGE_KEY)).toBe(corrupt);
    expect(localStorage.getItem(REVIEW_BACKUP_KEY)).toBeNull();
    if (kind !== 'project') expect(textarea().value).toBe(kind === 'edit' ? 'newer draft' : 'preserve my range');
  });

  it('preserves all projects and uses the last durable collection without committing pending edits', async () => {
    await renderPanel();
    const id = await addComment('new:2', 'readable');
    const here = stored()[0];
    const elsewhere = { ...here, id: 'second', workspacePath: WORKSPACE_B, body: 'private elsewhere' };
    localStorage.setItem(REVIEW_COMMENTS_STORAGE_KEY, JSON.stringify({ version: 2, comments: [here, elsewhere] }));
    await remount();
    click(commentAction(id, 'edit'));
    typeInto(textarea(), 'pending edit');
    localStorage.setItem(REVIEW_COMMENTS_STORAGE_KEY, corrupt);
    click(composerAction('save-comment'));
    click(recoveryButton('Recover comments…'));
    expect(warning().textContent).toContain('2 readable comments');
    expect(container.textContent).not.toContain('private elsewhere');
    click(recoveryButton('Back up and recover'));
    expect(stored()).toEqual([here, elsewhere]);
    expect(textarea().value).toBe('pending edit');
    click(composerAction('save-comment'));
    await settle();
    expect(stored()).toContainEqual(elsewhere);
    expect(stored().find(row => row.id === id)?.body).toBe('pending edit');
  });

  it('offers only backup access when readable legacy comments changed during an edit', async () => {
    await renderPanel();
    const id = await addComment('new:2', 'visible');
    const legacy = JSON.stringify({ version: 1, comments: [{ ...stored()[0], body: 'other edits' }] });
    click(commentAction(id, 'edit'));
    typeInto(textarea(), 'my version');
    localStorage.setItem(REVIEW_COMMENTS_STORAGE_KEY, corrupt);
    localStorage.setItem('truongcode.ui.reviewComments.v1', legacy);
    click(composerAction('save-comment'));
    await settle();
    expect(warning().textContent).toContain('Recovery is blocked');
    expect(warning().textContent).not.toContain('Back up and recover');
    expect(recoveryButton('Copy unreadable data as JSON').disabled).toBe(false);
    expect(localStorage.getItem(REVIEW_COMMENTS_STORAGE_KEY)).toBe(corrupt);
    expect(localStorage.getItem('truongcode.ui.reviewComments.v1')).toBe(legacy);
    expect(textarea().value).toBe('my version');
  });
});

describe('ReviewPanel Comment on selected lines', () => {
  const control = () => container.querySelector<HTMLButtonElement>('[data-testid="review-comment-selection"]')!;
  const quote = () => container.querySelector<HTMLButtonElement>('[data-testid="review-quote-action"]')!;
  const code = (key: string) => container.querySelector<HTMLElement>(`[data-review-anchor="${key}"] .diff-text`)!;
  function select(from: string, to: string) {
    const first = code(from);
    const last = code(to);
    const selection = window.getSelection()!;
    selection.removeAllRanges();
    selection.setBaseAndExtent(last, last.childNodes.length, first, 0);
    act(() => { document.dispatchEvent(new Event('selectionchange')); });
  }

  it.each(['quote', 'comment'])('retires a pressed %s immediately on refresh, including byte-identical results', async kind => {
    await renderPanel();
    select('new:2', 'new:4');
    const target = kind === 'quote' ? quote : control;
    const previous = target();
    expect(previous.disabled).toBe(false);
    act(() => { previous.dispatchEvent(new MouseEvent('mousedown', { button: 0, bubbles: true })); });
    let finish!: (result: SessionReview) => void;
    vi.mocked(reviewChanges).mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
    await rerender({ refreshKey: 1 });
    expect(container.querySelector('[data-review-diff]')).toBeNull();
    expect(quote().disabled).toBe(true);
    expect(control().disabled).toBe(true);
    await act(async () => finish(REVIEW));
    expect(quote().disabled).toBe(true);
    expect(control().disabled).toBe(true);
    select('new:2', 'new:4');
    expect(target().disabled).toBe(false);
    click(previous);
    expect(onQuote).not.toHaveBeenCalled();
    expect(composerEl()).toBeNull();
    expect(window.getSelection()?.isCollapsed).toBe(false);
    click(target());
    if (kind === 'quote') {
      expect(onQuote).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ detail: PATH + ':2-4 (new)' }));
      expect(composerEl()).toBeNull();
    } else {
      expect(textarea().getAttribute('aria-label')).toBe('Comment on src/app.ts:2–4');
      expect(onQuote).not.toHaveBeenCalled();
    }
    expect(reviewChanges).toHaveBeenCalledTimes(2);
    expect(stored()).toEqual([]);
  });

  it('offers an accessible header action, opens a blank composer and keeps saving explicit', async () => {
    await renderPanel();
    expect(control().disabled).toBe(true);
    expect(control().getAttribute('aria-label')).toBe('Comment on selected lines');
    select('new:2', 'new:4');
    expect(control().disabled).toBe(false);
    expect(quote().disabled).toBe(false);
    // jsdom collapses document selections onto focused buttons. Require
    // this stale invocation to do nothing, then restore the live range.
    control().focus();
    expect(window.getSelection()?.isCollapsed).toBe(true);
    click(control());
    expect(composerEl()).toBeNull();
    select('new:2', 'new:4');
    expect(document.activeElement).toBe(control());
    click(control());
    await settle();
    expect(onQuote).not.toHaveBeenCalled();
    expect(stored()).toEqual([]);
    expect(document.activeElement).toBe(textarea());
    expect(textarea().value).toBe('');
    expect(textarea().getAttribute('aria-label')).toBe('Comment on src/app.ts:2–4');
    // Focusing the editor creates an empty caret range in jsdom.
    expect(window.getSelection()?.isCollapsed).toBe(true);
    expect(window.getSelection()?.toString()).toBe('');
    expect(code('new:2').contains(window.getSelection()!.anchorNode)).toBe(false);
    expect(container.querySelectorAll('[data-review-range="active"]')).toHaveLength(3);
    expect(control().disabled).toBe(true);
    typeInto(textarea(), 'selected block');
    click(composerAction('save-comment'));
    await settle();
    expect(stored()).toHaveLength(1);
    expect(stored()[0]).toMatchObject({
      line: 2, endLine: 4, side: 'new', body: 'selected block',
      lineText: APP_DIFF.split('\n').slice(5, 8).map(line => line.slice(1)).join('\n'),
    });
  });

  it('does not replace pending text or a deletion, and keeps ordinary Quote available', async () => {
    await renderPanel();
    const id = await addComment('new:2', 'saved comment');
    click(commentAction(id, 'delete'));
    select('new:3', 'new:4');
    expect(control().disabled).toBe(true);
    expect(quote().disabled).toBe(false);
    click(commentAction(id, 'cancel-delete'));
    click(commentAction(id, 'edit'));
    const input = textarea();
    typeInto(input, 'my pending edit');
    select('new:3', 'new:4');
    expect(control().disabled).toBe(true);
    click(control());
    expect(input.value).toBe('my pending edit');
    expect(textarea()).toBe(input);
    expect(stored()[0].body).toBe('saved comment');
    click(quote());
    expect(onQuote).toHaveBeenCalledWith(expect.objectContaining({ role: 'review', detail: PATH + ':3-4 (new)' }));
    expect(textarea().value).toBe('my pending edit');
  });

  it('binds the literal file and the old side without parsing a clipped quote label', async () => {
    const name = 'src/' + 'long_'.repeat(25) + 'unit (old) - 13.ts';
    vi.mocked(reviewChanges).mockResolvedValue(makeReview([{
      ...GONE_FILE, path: name, diff: GONE_DIFF.replace(GONE_FILE.path, name),
    }]));
    await renderPanel();
    select('old:1', 'old:2');
    click(control());
    await settle();
    expect(textarea().getAttribute('aria-label')).toBe('Comment on ' + name + ':1–2 (old)');
    typeInto(textarea(), 'selected removal');
    click(composerAction('save-comment'));
    expect(stored()[0]).toMatchObject({ path: name, side: 'old', line: 1, endLine: 2 });
  });

  it('does not activate after a changed selection, modal, hidden panel or replaced project', async () => {
    await renderPanel();
    select('new:3', 'new:4');
    const stale = control();
    const modal = document.createElement('div');
    modal.setAttribute('aria-modal', 'true');
    document.body.append(modal);
    try {
      click(stale);
      expect(composerEl()).toBeNull();
    } finally { modal.remove(); }
    window.getSelection()!.removeAllRanges();
    click(stale);
    expect(composerEl()).toBeNull();
    select('new:3', 'new:4');
    await rerender({ open: false });
    click(stale);
    await rerender({ open: true, workspacePath: WORKSPACE_B });
    expect(composerEl()).toBeNull();
    expect(control().disabled).toBe(true);
    expect(stored()).toEqual([]);
    expect(onQuote).not.toHaveBeenCalled();
  });

  it.each([
    ['truncated', { ...APP_FILE, truncated: true }],
    ['clipped', { ...APP_FILE, diff: APP_DIFF.replace('const prefix', 'x'.repeat(520)) }],
    ['mismatched header', { ...APP_FILE, diff: APP_DIFF.replace('b/src/app.ts', 'b/other.ts') }],
    ['incomplete', { ...APP_FILE, diff: APP_DIFF.replace('+1,5', '+1,6') }],
  ] as const)('does not offer a comment on a %s source, but retains Quote', async (_, file) => {
    vi.mocked(reviewChanges).mockResolvedValue(makeReview([file]));
    await renderPanel();
    selectDiffLine(code('new:2'));
    expect(control().disabled).toBe(true);
    expect(quote().disabled).toBe(false);
    click(quote());
    expect(onQuote).toHaveBeenCalledTimes(1);
    expect(composerEl()).toBeNull();
  });
});

describe('Unfinished review comments', () => {
  const tray = () => container.querySelector<HTMLElement>('.review-parked');
  const resume = () => container.querySelector<HTMLButtonElement>('[aria-label="Resume unfinished comment"]');
  const text = () => tray()?.querySelector('textarea');
  const action = (label: string) => Array.from(tray()!.querySelectorAll('button'))
    .find(button => button.textContent === label)!;
  const words = '  🪴 private words\nline two  ';
  const options = (): Partial<ReviewPanelProps> & { draftMemory: ReviewDraftMemory } =>
    ({ sessionCreatedAt: 123, draftMemory: { entries: [] } });

  // Let the actual Web Crypto calls complete before asserting a possible
  // match. No timing assumptions about the worker or machine.
  async function setup(extra: Partial<ReviewPanelProps> = {}) {
    const digests = vi.spyOn(crypto.subtle, 'digest');
    const settleDigests = async () => {
      await act(async () => { await Promise.all(digests.mock.results.map(result => result.value)); });
    };
    const panel = { ...options(), ...extra };
    await renderPanel(panel);
    return { panel, memory: panel.draftMemory, digests, settleDigests };
  }

  it('recovers a single draft on the exact side only after Resume, with backwards selection and scroll', async () => {
    const { panel, memory, digests, settleDigests } = await setup();
    await openComposer('old:2');
    typeInto(textarea(), 'intermediate');
    typeInto(textarea(), words);
    textarea().setSelectionRange(2, 9, 'backward');
    textarea().scrollTop = 12;
    await remount({ ...panel, sessionCreatedAt: 124 });
    expect(tray()).toBeNull();
    expect(digests).toHaveBeenCalledTimes(1);
    expect(memory.entries).toHaveLength(1);
    expect(JSON.stringify(memory)).not.toMatch(/function greet|return "hi"|snapshot|review_ticket/);
    expect(JSON.stringify(localStorage)).not.toContain('private words');
    await remount({ ...panel, workspacePath: WORKSPACE_B });
    expect(tray()).toBeNull();
    await remount({ ...panel, sessionId: SESSION_ID_2 });
    expect(tray()).toBeNull();
    vi.mocked(reviewChanges).mockResolvedValue({ ...REVIEW, review_ticket: 'renewed ticket' });
    await remount(panel);
    await settleDigests();
    expect(composerEl()).toBeNull();
    expect(text()).toBeNull();
    expect(tray()?.textContent).toContain('(old)');
    expect(container.textContent).not.toContain('private words');
    expect(onQuote).not.toHaveBeenCalled();
    click(resume()!);
    expect(textarea()).toBe(document.activeElement);
    const input = textarea();
    expect([input.value, input.selectionStart, input.selectionEnd, input.selectionDirection, input.scrollTop])
      .toEqual([words, 2, 9, 'backward', 12]);
    expect(composerEl()?.dataset.reviewComposer).toBe('old:2');
    click(composerAction('save-comment'));
    await settle();
    expect(stored()).toMatchObject([{ side: 'old', line: 2, body: words.trim() }]);
    expect(memory.entries).toEqual([]);
    expect(tray()).toBeNull();
  });

  it('keeps one hidden draft through Undo, a second hide, panel close and a fresh review', async () => {
    const { memory, settleDigests } = await setup();
    await openComposer('new:2');
    typeInto(textarea(), words);
    click(toggleButton());
    expect(memory.entries).toHaveLength(1);
    expect(tray()).toBeNull();
    expect(undoDraft()!.getAttribute('aria-label')).toBe('Undo hiding comment');
    click(undoDraft()!);
    expect(textarea().value).toBe(words);
    typeInto(textarea(), words + ' again');
    expect(memory.entries).toHaveLength(1);
    click(toggleButton());
    await rerender({ open: false });
    await rerender({ open: true });
    await settleDigests();
    expect(undoDraft()).toBeNull();
    click(resume()!);
    expect(textarea().value).toBe(words + ' again');
    pressKey(textarea(), 'Escape');
    expect(memory.entries).toHaveLength(0);
    await rerender({ open: false });
    await rerender({ open: true });
    expect(tray()).toBeNull();
    expect(stored()).toEqual([]);
  });

  it('rebuilds a backward range from current lines, preserves Undo and refuses giant pastes without truncation', async () => {
    const { memory, settleDigests } = await setup();
    await openComposer('new:4');
    typeInto(textarea(), words);
    pressKey(lineButton('new:2'), 'Enter', { shiftKey: true });
    typeInto(textarea(), 'x'.repeat(MAX_REVIEW_DRAFT_LENGTH + 1));
    expect(textarea().value).toBe(words);
    expect(composerEl()?.textContent).toContain('too large');
    await rerender({ open: false });
    expect(tray()).toBeNull();
    await rerender({ open: true });
    await settleDigests();
    click(resume()!);
    expect(textarea().getAttribute('aria-label')).toBe('Comment on src/app.ts:2–4');
    expect(composerEl()?.dataset.reviewComposer).toBe('new:4');
    expect(textarea().value).toBe(words);
    click(composerAction('cancel-composer'));
    expect(memory.entries).toHaveLength(0);
    click(undoDraft()!);
    expect(memory.entries).toHaveLength(1);
    click(composerAction('save-comment'));
    expect(stored()).toMatchObject([{ side: 'new', line: 2, endLine: 4, body: words.trim() }]);
    expect(memory.entries).toHaveLength(0);
  });

  it.each(['edit', 'reply'])('resumes %s only with a still-exact parent and thread', async mode => {
    const { panel, memory, settleDigests } = await setup();
    const id = await addComment('new:3', 'parent text is private too');
    click(commentAction(id, mode));
    typeInto(textarea(), words);
    await remount(panel);
    await settleDigests();
    expect(JSON.stringify(memory)).not.toContain('parent text');
    click(resume()!);
    expect(textarea().value).toBe(words);
    expect(composerEl()?.dataset.reviewComposerMode).toBe(mode);
    await remount(panel);
    await settleDigests();
    // Another window committed just before activation. No storage event yet.
    const root = stored()[0]!;
    localStorage.setItem(REVIEW_COMMENTS_STORAGE_KEY, JSON.stringify({ version: REVIEW_COMMENTS_VERSION,
      comments: [root, { ...root, id: 'extern', parentId: id, body: 'recent reply' }] }));
    click(resume()!);
    expect(composerEl()).toBeNull();
    expect(resume()).toBeNull();
    expect(text()?.value).toBe(words);
    expect(memory.entries).toHaveLength(1);
    expect(stored()).toHaveLength(2);
    await remount(panel);
    await settleDigests();
    expect(resume()).toBeNull();
  });

  it.each(['diff', 'baseline', 'source', 'truncated', 'ambiguous', 'missing', 'crypto', 'wrong chat'])(
    'permits only text recovery and an explicit discard after %s changes', async reason => {
      const { panel, memory, digests, settleDigests } = await setup();
      await openComposer('new:2');
      typeInto(textarea(), words);
      const file = { ...APP_FILE };
      const changed = makeReview([file]);
      if (reason === 'diff') file.diff = file.diff.replace('export const done', 'export const later');
      if (reason === 'baseline') changed.baseline!.snapshot_id = 'different';
      if (reason === 'source') changed.source = 'branch';
      if (reason === 'truncated') file.truncated = true;
      if (reason === 'ambiguous') changed.files.push({ ...file, path: file.path.toUpperCase() });
      if (reason === 'missing') changed.files = [];
      if (reason === 'wrong chat') changed.session_id = SESSION_ID_2;
      if (reason === 'crypto') digests.mockImplementation(() => { throw new Error('unavailable'); });
      vi.mocked(reviewChanges).mockResolvedValue(changed);
      await remount(panel);
      await settleDigests();
      expect(resume()).toBeNull();
      expect(text()).toBeNull();
      click(action('Text'));
      expect(text()?.readOnly).toBe(true);
      expect(text()?.value).toBe(words);
      click(action('Select text'));
      expect(document.activeElement).toBe(text());
      expect(text()?.selectionEnd).toBe(words.length);
      pressKey(text()!, 'Escape');
      expect(text()).toBeNull();
      click(action('Text'));
      click(action('Discard…'));
      click(action('Keep draft'));
      expect(memory.entries).toHaveLength(1);
      click(action('Discard…'));
      click(action('Confirm discard'));
      expect(memory.entries).toHaveLength(0);
      expect(tray()).toBeNull();
      expect(stored()).toEqual([]);
      expect(onQuote).not.toHaveBeenCalled();
    });

  it('keeps a blank workspace review independent from named chats and from a different workspace', async () => {
    vi.mocked(reviewChanges).mockImplementation(async (source = 'session', _base, sessionId) =>
      makeReview(undefined, {
        ...whereSource(source, null, 'changes'),
        session_id: sessionId ?? '00000000-0000-0000-0000-000000000000',
      }));
    const { panel, settleDigests } = await setup({ sessionId: null, sessionCreatedAt: null });
    click(sourceTab('uncommitted'));
    await settle();
    await openComposer('new:2');
    typeInto(textarea(), words);
    await remount({ ...panel, sessionId: SESSION_ID, sessionCreatedAt: 12 });
    expect(tray()).toBeNull();
    await remount({ ...panel, workspacePath: WORKSPACE_B });
    expect(tray()).toBeNull();
    await remount(panel);
    expect(resume()).toBeNull();
    click(sourceTab('uncommitted'));
    await settle();
    await settleDigests();
    click(resume()!);
    expect(textarea().value).toBe(words);
  });

  it('matches a branch draft only in the exact base, branch and whitespace configuration', async () => {
    let base = 'main';
    let branch = 'feature';
    vi.mocked(reviewChanges).mockImplementation(async (source = 'session', _base, _id, whitespace) =>
      makeReview(undefined, { ...whereSource(source, source === 'branch' ? base : null, 'comparison'),
        current_branch: branch, ignore_whitespace: !!whitespace }));
    const { panel, settleDigests } = await setup();
    const comparison = async () => {
      click(sourceTab('branch'));
      await settle();
      await settleDigests();
      expect(resume()).toBeNull();
      click(container.querySelector<HTMLInputElement>('[data-testid="review-ignore-whitespace"]')!);
      await settle();
      await settleDigests();
    };
    await comparison();
    await openComposer('new:3');
    typeInto(textarea(), words);
    for (const [other, current] of [['main', 'other'], ['stable', 'feature'], ['main', 'feature']]) {
      [base, branch] = [other, current];
      await remount(panel);
      await settleDigests();
      expect(tray()?.textContent).toContain('Branch vs main · Ignore whitespace');
      expect(resume()).toBeNull();
      await comparison();
      if (base !== 'main' || branch !== 'feature') expect(resume()).toBeNull();
    }
    click(resume()!);
    expect(textarea().value).toBe(words);
  });

  it('ignores a late digest in a different chat and waits for the original even on an immediate return', async () => {
    const hash = crypto.subtle.digest.bind(crypto.subtle);
    const { digests, settleDigests } = await setup();
    let release!: () => void;
    const blocked = new Promise<void>(resolve => { release = resolve; });
    digests.mockImplementationOnce(async (algorithm, bytes) => {
      const result = await hash(algorithm, bytes);
      await blocked;
      return result;
    });
    await openComposer('new:2');
    typeInto(textarea(), words);
    try {
      await rerender({ open: false });
      await rerender({ open: true });
      await act(async () => { await digests.mock.results[1]!.value; });
      expect(resume()).toBeNull();
      await rerender({ sessionId: SESSION_ID_2 });
      expect(tray()).toBeNull();
      await rerender({ sessionId: SESSION_ID });
      await act(async () => { await digests.mock.results.at(-1)!.value; });
      expect(resume()).toBeNull();
    } finally {
      release();
      await settleDigests();
    }
    expect(text()).toBeNull();
    expect(composerEl()).toBeNull();
    click(resume()!);
    expect(textarea().value).toBe(words);
  });

  it('keeps each interrupted comment at capacity, then reuses the slot for the chosen draft only', async () => {
    const { memory, settleDigests } = await setup();
    for (let i = 0; i < MAX_REVIEW_DRAFTS; i++) {
      await openComposer('new:3');
      typeInto(textarea(), words + i);
      await rerender({ open: false });
      await rerender({ open: true });
      await settleDigests();
    }
    await openComposer('old:2');
    expect(composerEl()).toBeNull();
    expect(memory.entries).toHaveLength(MAX_REVIEW_DRAFTS);
    const select = tray()!.querySelector('select')!;
    act(() => {
      select.selectedIndex = MAX_REVIEW_DRAFTS - 1;
      select.dispatchEvent(new Event('change', { bubbles: true }));
    });
    await settleDigests();
    click(resume()!);
    expect(textarea().value).toBe(words + '0');
    typeInto(textarea(), 'latest');
    click(composerAction('save-comment'));
    expect(stored()).toMatchObject([{ body: 'latest' }]);
    expect(memory.entries).toHaveLength(MAX_REVIEW_DRAFTS - 1);
    await openComposer('old:2');
    typeInto(textarea(), 'new row');
    expect(memory.entries).toHaveLength(MAX_REVIEW_DRAFTS);
    expect(memory.entries.at(-1)?.body).toBe(words + '1');
  });
});
