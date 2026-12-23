// @vitest-environment jsdom
// T97 DOM tests for review comment threads + resolve in the Review tab:
// reply composer (open/autofocus/save/cancel/Cmd+Enter/empty/over-cap), reply
// threading (one level, indented, chronological), reply edit/delete, resolve /
// reopen / collapsed summary / Show thread / Hide thread, the Show resolved
// toggle, markers + counts (gutter/toolbar/summary bar/file row/diff header),
// Send to chat for root + reply (+ T49 selection quoting), cascade delete
// confirmation copy, detached + changed threads, the in-UI v1 → v2 migration
// and the 30-reply thread cap.

import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ReviewPanel, type ReviewPanelProps } from '../components/ReviewPanel';
import type { ReviewFile, SessionReview } from '../contract';
import {
  addReviewComment,
  buildReviewAnchors,
  loadReviewComments,
  MAX_REVIEW_COMMENT_BODY,
  MAX_REVIEW_REPLIES_PER_THREAD,
  replyToComment,
  REVIEW_COMMENT_ERRORS,
  REVIEW_COMMENTS_LEGACY_STORAGE_KEY,
  REVIEW_COMMENTS_STORAGE_KEY,
  REVIEW_COMMENTS_VERSION,
  saveReviewComments,
} from '../lib/reviewComments';
import type { QuoteDraft } from '../lib/messageQuotes';
import { reviewQuoteTarget } from '../lib/reviewCommentReveal';

vi.mock('../contract', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../contract')>();
  return { ...actual, reviewSession: vi.fn(), reviewChanges: vi.fn() };
});
import { reviewChanges } from '../contract';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const SESSION_ID = '11111111-1111-4111-8111-111111111111';
const WORKSPACE_A = '/repo/alpha';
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

const APP_FILE: ReviewFile = {
  path: PATH,
  status: 'modified',
  additions: 2,
  deletions: 1,
  diff: APP_DIFF,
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

function makeReview(files: ReviewFile[] = [APP_FILE, OTHER_FILE]): SessionReview {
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
  };
}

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

function pressKey(target: HTMLElement, key: string, init: KeyboardEventInit = {}): void {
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

function q<T extends Element = HTMLElement>(selector: string): T {
  const node = container.querySelector<T>(selector);
  if (node === null) throw new Error(`Missing ${selector}`);
  return node;
}

function qa<T extends Element = HTMLElement>(selector: string): T[] {
  return Array.from(container.querySelectorAll<T>(selector));
}

function lineButton(key: string): HTMLButtonElement {
  return q<HTMLButtonElement>(`[data-review-comment-button="${key}"]`);
}

function threadEl(rootId: string): HTMLElement | null {
  return container.querySelector<HTMLElement>(`[data-review-thread-id="${rootId}"]`);
}

function articles(rootNode: ParentNode = container): HTMLElement[] {
  return Array.from(rootNode.querySelectorAll<HTMLElement>('[data-review-comment-id]'));
}

function composerEl(): HTMLElement | null {
  return container.querySelector<HTMLElement>('[data-review-composer]');
}

function textarea(): HTMLTextAreaElement {
  return q<HTMLTextAreaElement>('[data-review-comment-input]');
}

function composerAction(action: string): HTMLButtonElement {
  return q<HTMLButtonElement>(`[data-review-composer] [data-review-comment-action="${action}"]`);
}

/** Action scoped to one comment card (root or reply); replies are siblings, not nested. */
function commentAction(commentId: string, action: string): HTMLButtonElement {
  return q<HTMLButtonElement>(
    `[data-review-comment-id="${commentId}"] [data-review-comment-action="${action}"]`,
  );
}

function hasCommentAction(commentId: string, action: string): boolean {
  return (
    container.querySelector(
      `[data-review-comment-id="${commentId}"] [data-review-comment-action="${action}"]`,
    ) !== null
  );
}

/** Action scoped to a whole thread (collapsed summary, strip or root card). */
function threadAction(rootId: string, action: string): HTMLButtonElement {
  return q<HTMLButtonElement>(
    `[data-review-thread-id="${rootId}"] [data-review-comment-action="${action}"]`,
  );
}

function toggleButton(): HTMLButtonElement {
  return q<HTMLButtonElement>('[data-testid="review-comments-toggle"]');
}

function showResolvedToggle(): HTMLButtonElement {
  return q<HTMLButtonElement>('[data-testid="review-show-resolved"]');
}

function commentsBar(): HTMLElement | null {
  return container.querySelector<HTMLElement>('[data-testid="review-comments-bar"]');
}

function detailRowText(): string {
  return container.querySelector<HTMLElement>('.review-diff-head')?.textContent ?? '';
}

function stored(): ReturnType<typeof loadReviewComments> {
  return loadReviewComments();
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
  const saved = stored();
  if (saved.length > 0) return saved[saved.length - 1].id;
  const cards = articles();
  const last = cards[cards.length - 1];
  if (last === undefined) throw new Error('Comment was not rendered');
  return last.getAttribute('data-review-comment-id') ?? '';
}

function replyButton(commentId: string): HTMLButtonElement {
  return commentAction(commentId, 'reply');
}

/** Open the reply composer from a root or reply card and save a reply. */
async function addReply(targetId: string, body: string): Promise<string> {
  click(replyButton(targetId));
  await settle();
  typeInto(textarea(), body);
  click(composerAction('save-comment'));
  await settle();
  const saved = stored();
  if (saved.length > 0) return saved[saved.length - 1].id;
  const list = articles();
  const last = list[list.length - 1];
  if (last === undefined) throw new Error('Reply was not rendered');
  return last.getAttribute('data-review-comment-id') ?? '';
}

function selectDiffLine(anchorKey: string): void {
  const node = q(`[data-review-anchor="${anchorKey}"] .diff-text`);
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

beforeEach(() => {
  localStorage.clear();
  vi.mocked(reviewChanges).mockReset();
  vi.mocked(reviewChanges).mockResolvedValue(makeReview());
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
// Reply composer + threading
// ---------------------------------------------------------------------------

describe('ReviewPanel — reply composer + threaded replies (T97)', () => {
  it('opens the reply composer under the thread with focus, validates empty, and saves an indented reply', async () => {
    await renderPanel();
    const rootId = await addComment('new:2', 'Why this prefix?');
    expect(articles()).toHaveLength(1);

    click(replyButton(rootId));
    await settle();
    const box = composerEl();
    expect(box?.getAttribute('data-review-composer')).toBe(`reply:${rootId}`);
    expect(box?.getAttribute('data-review-composer-mode')).toBe('reply');
    expect(box?.getAttribute('data-review-composer-parent')).toBe(rootId);
    expect(box?.getAttribute('data-review-composer-reply-to')).toBe(rootId);
    expect(box?.closest(`[data-review-thread-id="${rootId}"]`)).toBeTruthy();
    expect(box?.closest('.review-thread-replies')).toBeNull();
    expect(box?.textContent).toContain('Add reply');
    expect(box?.textContent).toContain('src/app.ts:2');
    expect(box?.querySelector('.review-comment-length')?.textContent).toBe('0/4,000');
    expect(document.activeElement).toBe(textarea());
    expect(textarea().getAttribute('aria-label')).toBe('Reply to comment on src/app.ts:2');
    expect(textarea().getAttribute('placeholder')).toBe('Write a reply…');
    expect(composerAction('save-comment').textContent).toBe('Reply');
    // Only one composer exists; the root card keeps its body + actions visible.
    expect(qa('[data-review-composer]')).toHaveLength(1);
    expect(commentAction(rootId, 'resolve')).toBeTruthy();

    // Empty save: inline error, nothing stored, composer stays open + focused.
    click(composerAction('save-comment'));
    await settle();
    expect(container.querySelector('[data-review-comment-error]')?.textContent).toContain(
      REVIEW_COMMENT_ERRORS.empty,
    );
    expect(textarea().getAttribute('aria-invalid')).toBe('true');
    expect(stored()).toHaveLength(1);
    expect(articles()).toHaveLength(1);
    expect(document.activeElement).toBe(textarea());

    // Save a real reply (trimmed), focus lands on the new reply's Reply action.
    typeInto(textarea(), '  It keeps the message readable.  ');
    expect(composerEl()?.querySelector('.review-comment-length')?.textContent).toBe('30/4,000');
    click(composerAction('save-comment'));
    await settle();
    expect(composerEl()).toBeNull();
    const list = articles();
    expect(list).toHaveLength(2);
    const reply = list[1];
    const replyId = reply.getAttribute('data-review-comment-id') ?? '';
    expect(replyId).not.toBe(rootId);
    expect(reply.getAttribute('data-review-comment-kind')).toBe('reply');
    expect(reply.getAttribute('data-review-comment-parent')).toBe(rootId);
    const repliesWrap = q(`[data-review-thread-id="${rootId}"] [data-review-thread-replies]`);
    expect(repliesWrap.contains(reply)).toBe(true);
    expect(repliesWrap.contains(list[0])).toBe(false);
    expect(reply.querySelector('.review-comment-author')?.textContent).toBe('You');
    expect(reply.querySelector('.review-comment-body')?.textContent).toBe(
      'It keeps the message readable.',
    );
    expect(reply.querySelector('.review-comment-time')?.textContent).toBe('just now');
    expect(reply.querySelector('.review-comment-loc')?.textContent).toBe('src/app.ts:2');
    expect(reply.querySelector('[data-review-comment-action="resolve"]')).toBeNull();
    expect(reply.querySelector('[data-review-comment-action="reopen"]')).toBeNull();
    expect(document.activeElement).toBe(replyButton(replyId));

    // Persisted reply: root anchor inherited, root-relative parent, own body/time.
    const saved = stored();
    expect(saved).toHaveLength(2);
    const savedRoot = saved.find((comment) => comment.id === rootId);
    const savedReply = saved.find((comment) => comment.id === replyId);
    expect(savedReply).toMatchObject({
      parentId: rootId,
      workspacePath: WORKSPACE_A,
      path: PATH,
      side: 'new',
      line: 2,
      lineText: '  const prefix = "hello";',
      body: 'It keeps the message readable.',
      author: 'You',
      resolved: false,
      resolvedAt: null,
    });
    expect(savedReply?.createdAt).toBeGreaterThanOrEqual(savedRoot?.createdAt ?? 0);
    expect(savedRoot?.body).toBe('Why this prefix?');
    expect(savedRoot?.resolved).toBe(false);

    // Counts now include the reply everywhere (gutter, toolbar, bar, row, header).
    expect(lineButton('new:2').querySelector('[data-review-comment-count]')?.textContent).toBe('2');
    expect(lineButton('new:2').getAttribute('aria-label')).toBe(
      'Comment on line 2 — 2 comments',
    );
    expect(toggleButton().getAttribute('data-review-comment-total')).toBe('2');
    expect(toggleButton().getAttribute('data-review-reply-total')).toBe('1');
    expect(toggleButton().getAttribute('data-review-thread-total')).toBe('1');
    expect(toggleButton().getAttribute('data-review-thread-open')).toBe('1');
    expect(commentsBar()?.textContent).toContain('2 comments · 1 reply · Open (1) · Resolved (0)');
    expect(
      q(`[data-review-path="${PATH}"] [data-review-file-comment-count]`).getAttribute(
        'data-review-file-comment-count',
      ),
    ).toBe('2');
    expect(
      q('[data-review-diff-comment-total]').getAttribute('data-review-diff-comment-total'),
    ).toBe('2');
    expect(detailRowText()).toContain('2');
  });

  it('opening Reply from a reply attaches to the root, keeps chronological order, and supports Ctrl/Cmd+Enter + Esc', async () => {
    await renderPanel();
    const rootId = await addComment('new:2', 'root');
    const firstReply = await addReply(rootId, 'first reply');
    expect(stored().filter((comment) => comment.parentId === rootId)).toHaveLength(1);

    // Reply on the reply: the composer is labelled as a reply-to-reply and
    // still renders under the thread (attaches to the root on save).
    click(replyButton(firstReply));
    await settle();
    expect(composerEl()?.getAttribute('data-review-composer')).toBe(`reply:${rootId}`);
    expect(composerEl()?.getAttribute('data-review-composer-reply-to')).toBe(firstReply);
    expect(textarea().getAttribute('aria-label')).toBe('Reply to reply on src/app.ts:2');
    expect(threadEl(rootId)?.contains(composerEl())).toBe(true);

    // Esc cancels without saving and returns focus to the Reply button used.
    typeInto(textarea(), 'never saved');
    pressKey(textarea(), 'Escape');
    await settle();
    expect(composerEl()).toBeNull();
    expect(stored()).toHaveLength(2);
    expect(document.activeElement).toBe(replyButton(firstReply));

    // Cmd+Enter saves a reply to the reply → attaches to the root.
    click(replyButton(firstReply));
    await settle();
    typeInto(textarea(), 'second reply');
    pressKey(textarea(), 'Enter', { metaKey: true });
    await settle();
    expect(composerEl()).toBeNull();
    expect(stored()).toHaveLength(3);
    const secondReply = articles()[2].getAttribute('data-review-comment-id') ?? '';
    expect(stored().find((comment) => comment.id === secondReply)?.parentId).toBe(rootId);
    expect(document.activeElement).toBe(replyButton(secondReply));

    // Ctrl+Enter also saves; reply order stays chronological under the root.
    click(replyButton(rootId));
    await settle();
    typeInto(textarea(), 'third reply');
    pressKey(textarea(), 'Enter', { ctrlKey: true });
    await settle();
    const replies = Array.from(
      q(`[data-review-thread-id="${rootId}"] [data-review-thread-replies]`).querySelectorAll<HTMLElement>(
        '[data-review-comment-id]',
      ),
    );
    expect(replies.map((card) => card.querySelector('.review-comment-body')?.textContent)).toEqual([
      'first reply',
      'second reply',
      'third reply',
    ]);
    expect(replies.every((card) => card.getAttribute('data-review-comment-parent') === rootId)).toBe(
      true,
    );
    expect(lineButton('new:2').querySelector('[data-review-comment-count]')?.textContent).toBe('4');
    expect(stored().filter((comment) => comment.parentId === rootId)).toHaveLength(3);
  });

  it('keeps the reply composer open with a live error over 4,000 code points and rejects the save', async () => {
    await renderPanel();
    const rootId = await addComment('new:2', 'root');
    click(replyButton(rootId));
    await settle();
    typeInto(textarea(), 'x'.repeat(MAX_REVIEW_COMMENT_BODY + 1));
    expect(container.querySelector('[data-review-comment-error]')?.textContent).toContain(
      REVIEW_COMMENT_ERRORS.tooLong,
    );
    expect(container.querySelector('.review-comment-length')?.textContent).toBe('4,001/4,000');
    click(composerAction('save-comment'));
    await settle();
    expect(stored()).toHaveLength(1);
    expect(composerEl()).not.toBeNull();
    expect(document.activeElement).toBe(textarea());

    // Exactly the cap saves; the thread grows by one reply.
    typeInto(textarea(), 'x'.repeat(MAX_REVIEW_COMMENT_BODY));
    expect(container.querySelector('[data-review-comment-error]')).toBeNull();
    click(composerAction('save-comment'));
    await settle();
    expect(composerEl()).toBeNull();
    expect(stored()).toHaveLength(2);
    expect(stored()[1].body).toHaveLength(MAX_REVIEW_COMMENT_BODY);
  });

  it('enforces the 30-reply thread cap in the UI with an inline error', async () => {
    // Seed a root + the maximum replies through the model (cheaper than 30 UI saves).
    const anchors = buildReviewAnchors(PATH, null, APP_DIFF);
    const anchor = anchors.find((entry) => entry.key === 'new:2');
    if (anchor === undefined) throw new Error('missing anchor');
    const rootAdded = addReviewComment(
      [],
      { anchor, scope: { workspacePath: WORKSPACE_A, sessionId: SESSION_ID, source: 'session' }, body: 'root' },
      { id: 'root-cap', now: 1_000 },
    );
    if (!rootAdded.ok) throw new Error('root seed failed');
    let comments = rootAdded.comments;
    for (let index = 0; index < MAX_REVIEW_REPLIES_PER_THREAD; index += 1) {
      const added = replyToComment(
        comments,
        { targetId: 'root-cap', body: `reply ${index}`, scope: { workspacePath: WORKSPACE_A, sessionId: SESSION_ID, source: 'session' } },
        { id: `reply-cap-${index}`, now: 2_000 + index },
      );
      if (!added.ok) throw new Error(added.message);
      comments = added.comments;
    }
    expect(saveReviewComments(comments)).toBe(true);
    await renderPanel();
    expect(articles()).toHaveLength(1 + MAX_REVIEW_REPLIES_PER_THREAD);

    click(replyButton('root-cap'));
    await settle();
    typeInto(textarea(), 'one too many');
    click(composerAction('save-comment'));
    await settle();
    expect(container.querySelector('[data-review-comment-error]')?.textContent).toContain(
      REVIEW_COMMENT_ERRORS.replyLimit,
    );
    expect(composerEl()).not.toBeNull();
    expect(stored()).toHaveLength(1 + MAX_REVIEW_REPLIES_PER_THREAD);
    expect(document.activeElement).toBe(textarea());
    // Cancel restores focus to the Reply action, not a line.
    click(composerAction('cancel-composer'));
    await settle();
    expect(document.activeElement).toBe(replyButton('root-cap'));
  });
});

// ---------------------------------------------------------------------------
// Reply edit + delete
// ---------------------------------------------------------------------------

describe('ReviewPanel — reply edit + delete (T97)', () => {
  it('edits a reply inline in its own card, keeps the root link, and marks it edited', async () => {
    await renderPanel();
    const rootId = await addComment('new:2', 'root body');
    const replyId = await addReply(rootId, 'original reply');
    const before = stored().find((comment) => comment.id === replyId);
    if (before === undefined) throw new Error('missing reply');

    click(commentAction(replyId, 'edit'));
    await settle();
    const box = composerEl();
    expect(box?.getAttribute('data-review-composer-mode')).toBe('edit');
    expect(box?.getAttribute('data-review-composer')).toBe(`edit:${replyId}`);
    expect(box?.closest(`[data-review-comment-id="${replyId}"]`)).toBeTruthy();
    expect(box?.textContent).toContain('Edit reply');
    expect(box?.textContent).toContain('src/app.ts:2');
    expect(textarea().value).toBe('original reply');
    expect(textarea().getAttribute('aria-label')).toBe('Edit reply on src/app.ts:2');
    expect(document.activeElement).toBe(textarea());
    // The reply body is hidden while editing; the root body stays.
    expect(container.querySelector(`[data-review-comment-id="${replyId}"] .review-comment-body`)).toBeNull();
    expect(container.querySelector(`[data-review-comment-id="${rootId}"] .review-comment-body`)?.textContent).toBe('root body');
    expect(qa('[data-review-composer]')).toHaveLength(1);

    typeInto(textarea(), 'revised reply');
    click(composerAction('save-comment'));
    await settle();
    expect(composerEl()).toBeNull();
    const replyCard = q(`[data-review-comment-id="${replyId}"]`);
    expect(replyCard.querySelector('.review-comment-body')?.textContent).toBe('revised reply');
    expect(replyCard.querySelector('.review-comment-edited')?.textContent).toBe('edited');
    const after = stored().find((comment) => comment.id === replyId);
    expect(after).toMatchObject({ parentId: rootId, body: 'revised reply' });
    expect(after?.id).toBe(replyId);
    expect(after?.createdAt).toBe(before.createdAt);
    expect(after?.updatedAt).toBeGreaterThanOrEqual(before.updatedAt);
    expect(after?.line).toBe(2);
    expect(after?.lineText).toBe(before.lineText);
    // The root is untouched.
    expect(stored().find((comment) => comment.id === rootId)?.body).toBe('root body');
    expect(document.activeElement).toBe(commentAction(replyId, 'edit'));

    // Blank edit is rejected; Cancel returns focus to the reply's Edit action.
    click(commentAction(replyId, 'edit'));
    await settle();
    typeInto(textarea(), '   ');
    click(composerAction('save-comment'));
    await settle();
    expect(container.querySelector('[data-review-comment-error]')?.textContent).toContain(
      REVIEW_COMMENT_ERRORS.empty,
    );
    expect(stored().find((comment) => comment.id === replyId)?.body).toBe('revised reply');
    click(composerAction('cancel-composer'));
    await settle();
    expect(composerEl()).toBeNull();
    expect(document.activeElement).toBe(commentAction(replyId, 'edit'));

    // Esc also cancels a reply edit without saving.
    click(commentAction(replyId, 'edit'));
    await settle();
    typeInto(textarea(), 'never saved');
    pressKey(textarea(), 'Escape');
    await settle();
    expect(composerEl()).toBeNull();
    expect(stored().find((comment) => comment.id === replyId)?.body).toBe('revised reply');
    expect(document.activeElement).toBe(commentAction(replyId, 'edit'));
  });

  it('confirms and deletes a reply only, leaving the root thread, and returns focus to the root Reply', async () => {
    await renderPanel();
    const rootId = await addComment('new:2', 'root');
    const first = await addReply(rootId, 'first reply');
    const second = await addReply(rootId, 'second reply');

    click(commentAction(first, 'delete'));
    await settle();
    const card = q(`[data-review-comment-id="${first}"]`);
    expect(card.querySelector('[data-review-comment-confirm]')?.textContent).toContain(
      'Delete this reply?',
    );
    expect(card.querySelector('[data-review-comment-action="confirm-delete"]')?.textContent).toBe(
      'Delete reply',
    );
    expect(card.querySelector('[data-review-comment-action="delete"]')).toBeNull();
    // Root card is independent and has no confirm open.
    expect(container.querySelector(`[data-review-comment-id="${rootId}"] [data-review-comment-confirm]`)).toBeNull();
    const cancel = q<HTMLButtonElement>('[data-review-comment-confirm] [data-review-comment-action="cancel-delete"]');
    expect(document.activeElement).toBe(cancel);
    expect(stored()).toHaveLength(3);

    // Cancel keeps everything and returns focus to the reply's Delete.
    click(cancel);
    await settle();
    expect(container.querySelector('[data-review-comment-confirm]')).toBeNull();
    expect(document.activeElement).toBe(commentAction(first, 'delete'));

    // Esc inside the confirmation cancels without closing the panel.
    click(commentAction(first, 'delete'));
    await settle();
    pressKey(commentAction(first, 'cancel-delete'), 'Escape');
    await settle();
    expect(container.querySelector('[data-review-comment-confirm]')).toBeNull();
    expect(stored()).toHaveLength(3);
    expect(onClose).not.toHaveBeenCalled();

    // Confirm removes only the first reply; root + second reply remain.
    click(commentAction(first, 'delete'));
    await settle();
    click(commentAction(first, 'confirm-delete'));
    await settle();
    expect(articles().map((article) => article.getAttribute('data-review-comment-id'))).toEqual([
      rootId,
      second,
    ]);
    expect(stored().map((comment) => comment.id)).toEqual([rootId, second]);
    expect(document.activeElement).toBe(replyButton(rootId));
    expect(lineButton('new:2').querySelector('[data-review-comment-count]')?.textContent).toBe('2');
    // The root still has exactly one reply keyed under it.
    expect(q(`[data-review-thread-id="${rootId}"]`).getAttribute('data-review-thread-reply-count')).toBe('1');
  });

  it('asks for explicit cascade confirmation before deleting a thread with replies', async () => {
    await renderPanel();
    const rootId = await addComment('new:2', 'root');
    const first = await addReply(rootId, 'first reply');
    await addReply(rootId, 'second reply');

    click(commentAction(rootId, 'delete'));
    await settle();
    const rootCard = q(`[data-review-comment-id="${rootId}"]`);
    const confirm = rootCard.querySelector('[data-review-comment-confirm]');
    expect(confirm?.textContent).toContain('Delete this thread and its 2 replies?');
    const confirmButton = rootCard.querySelector<HTMLButtonElement>(
      '[data-review-comment-action="confirm-delete"]',
    );
    expect(confirmButton?.textContent).toBe('Delete thread');
    expect(confirmButton?.getAttribute('aria-label')).toBe('Delete thread on src/app.ts:2 permanently');
    // Replies stay untouched until confirmation; cancel keeps the whole thread.
    expect(articles()).toHaveLength(3);
    expect(stored()).toHaveLength(3);
    click(commentAction(rootId, 'cancel-delete'));
    await settle();
    expect(stored()).toHaveLength(3);
    expect(articles()).toHaveLength(3);

    // Confirm: the root and both replies are removed (cascade).
    click(commentAction(rootId, 'delete'));
    await settle();
    click(commentAction(rootId, 'confirm-delete'));
    await settle();
    expect(articles()).toHaveLength(0);
    expect(threadEl(rootId)).toBeNull();
    expect(stored()).toEqual([]);
    expect(container.querySelector('[data-review-comments-bar]')).toBeNull();
    expect(lineButton('new:2').querySelector('[data-review-comment-count]')).toBeNull();
    expect(lineButton('new:2').getAttribute('aria-label')).toBe('Comment on line 2');
    expect(toggleButton().getAttribute('data-review-comment-total')).toBe('0');
    expect(document.activeElement).toBe(lineButton('new:2'));
    expect(first).not.toBe(rootId);

    // A root without replies keeps the T77 non-cascade confirm copy.
    const lone = await addComment('new:4', 'single comment');
    click(commentAction(lone, 'delete'));
    await settle();
    expect(q(`[data-review-comment-id="${lone}"] [data-review-comment-confirm]`).textContent).toContain(
      'Delete this comment?',
    );
    expect(q(`[data-review-comment-id="${lone}"] [data-review-comment-action="confirm-delete"]`).textContent).toBe(
      'Delete comment',
    );
  });
});

// ---------------------------------------------------------------------------
// Resolve / reopen / collapse / Show resolved
// ---------------------------------------------------------------------------

describe('ReviewPanel — resolve, reopen and collapsed resolved threads (T97)', () => {
  it.each([false, true])('reveals the exact staged reply only with its original root (changed=%s)', async changed => {
    await renderPanel();
    const rootId = await addComment('new:2', 'Original');
    const replyId = await addReply(rootId, 'Reply to stage');
    click(commentAction(rootId, 'resolve'));
    await settle();
    click(threadAction(rootId, 'show-thread'));
    await settle();
    click(commentAction(replyId, 'quote'));
    const target = reviewQuoteTarget(vi.mocked(onQuote).mock.calls[0][0]);
    if (!target) throw new Error('Missing staged reply origin');
    expect(target.root?.id).toBe(rootId);
    expect(target.comment.id).toBe(replyId);
    click(showResolvedToggle());
    await settle();
    expect(articles()).toHaveLength(0);
    if (changed) {
      localStorage.setItem(REVIEW_COMMENTS_STORAGE_KEY, JSON.stringify({
        version: REVIEW_COMMENTS_VERSION,
        comments: stored().map(row => row.id === rootId ? { ...row, body: 'Edited after staging' } : row),
      }));
    }
    const request = { target, valid: () => true, open: vi.fn(), finish: vi.fn() };
    await act(async () => root.render(createElement(ReviewPanel, { ...props, revealComment: request })));
    if (changed) {
      expect(request.open).not.toHaveBeenCalled();
      expect(articles()).toHaveLength(0);
      expect(request.finish).toHaveBeenCalledWith(expect.stringMatching(/changed/));
    } else {
      expect(request.open).toHaveBeenCalledTimes(1);
      expect(document.activeElement?.getAttribute('data-review-comment-id')).toBe(replyId);
      expect(threadEl(rootId)?.getAttribute('data-review-thread-collapsed')).toBe('false');
      expect(request.finish).toHaveBeenCalledWith(undefined);
    }
  });

  it('collapses a resolved thread into a compact summary bar, mutes the marker, and reopens/expands', async () => {
    await renderPanel();
    const rootId = await addComment('new:2', 'Why this prefix? It needs to stay short.\nSecond line.');
    const replyId = await addReply(rootId, 'Because it keeps the output readable.');
    await addReply(rootId, 'And it matches the rest of the file.');
    const rootBefore = stored().find((comment) => comment.id === rootId);
    if (rootBefore === undefined) throw new Error('missing root');

    // Resolve on the root card.
    click(commentAction(rootId, 'resolve'));
    await settle();
    const collapsed = threadEl(rootId);
    if (collapsed === null) throw new Error('missing collapsed thread');
    expect(collapsed.getAttribute('data-review-thread-resolved')).toBe('true');
    expect(collapsed.getAttribute('data-review-thread-collapsed')).toBe('true');
    expect(collapsed.getAttribute('data-review-thread-reply-count')).toBe('2');
    expect(collapsed.getAttribute('data-review-thread-comment-count')).toBe('3');
    // No full cards remain in the collapsed thread.
    expect(articles()).toHaveLength(0);
    expect(collapsed.querySelector('.review-thread-summary')?.textContent).toContain('Resolved');
    expect(collapsed.querySelector('.review-thread-summary-author')?.textContent).toBe('You');
    expect(collapsed.querySelector('.review-thread-summary-snippet')?.textContent).toBe(
      'Why this prefix? It needs to stay short. Second line.',
    );
    expect(collapsed.querySelector('[data-review-thread-reply-total="2"]')?.textContent).toBe(
      '2 replies',
    );
    expect(collapsed.querySelector('[data-review-comment-action="show-thread"]')?.textContent).toBe(
      'Show thread',
    );
    expect(collapsed.querySelector('[data-review-comment-action="reopen"]')?.textContent).toContain(
      'Reopen',
    );
    // Focus moved from the unmounted Resolve button to Reopen.
    expect(document.activeElement).toBe(threadAction(rootId, 'reopen'));

    // Stored resolution: root only, resolvedAt stamped, updatedAt unchanged.
    const resolvedRoot = stored().find((comment) => comment.id === rootId);
    expect(resolvedRoot).toMatchObject({ resolved: true });
    expect(resolvedRoot?.resolvedAt).toBeGreaterThanOrEqual(resolvedRoot?.createdAt ?? 0);
    expect(resolvedRoot?.updatedAt).toBe(rootBefore.updatedAt);
    expect(stored().find((comment) => comment.id === replyId)).toMatchObject({
      resolved: false,
      resolvedAt: null,
    });

    // Gutter marker: muted check style + "resolved" aria label, count stays total.
    const marker = lineButton('new:2');
    expect(marker.getAttribute('data-review-comment-resolved')).toBe('true');
    expect(marker.classList.contains('is-resolved')).toBe(true);
    expect(marker.querySelector('[data-review-comment-count]')?.textContent).toBe('3');
    expect(marker.getAttribute('aria-label')).toBe('Comment on line 2 — 3 comments, resolved');
    expect(marker.querySelector('svg')?.classList.contains('lucide-check')).toBe(true);
    // Counts: total 3, 0 open / 3 resolved comments, 0 open / 1 resolved thread.
    expect(toggleButton().getAttribute('data-review-comment-total')).toBe('3');
    expect(toggleButton().getAttribute('data-review-comment-open')).toBe('0');
    expect(toggleButton().getAttribute('data-review-comment-resolved')).toBe('3');
    expect(toggleButton().getAttribute('data-review-thread-open')).toBe('0');
    expect(toggleButton().getAttribute('data-review-thread-resolved')).toBe('1');
    expect(toggleButton().getAttribute('data-review-thread-total')).toBe('1');
    expect(commentsBar()?.textContent).toContain('3 comments · 2 replies · Open (0) · Resolved (1)');
    expect(commentsBar()?.getAttribute('data-review-bar-open')).toBe('0');
    expect(commentsBar()?.getAttribute('data-review-bar-resolved')).toBe('1');
    expect(
      q(`[data-review-path="${PATH}"] [data-review-file-comment-count]`).getAttribute(
        'data-review-file-comment-count',
      ),
    ).toBe('3');
    expect(
      q('[data-review-diff-comment-total]').getAttribute('data-review-diff-comment-total'),
    ).toBe('3');

    // Show thread expands the full thread with resolved controls + Hide thread.
    click(threadAction(rootId, 'show-thread'));
    await settle();
    const expanded = threadEl(rootId);
    if (expanded === null) throw new Error('missing expanded thread');
    expect(expanded.getAttribute('data-review-thread-collapsed')).toBe('false');
    expect(expanded.classList.contains('is-resolved')).toBe(true);
    expect(articles()).toHaveLength(3);
    expect(articles().map((card) => card.querySelector('.review-comment-body')?.textContent)).toEqual([
      'Why this prefix? It needs to stay short.\nSecond line.',
      'Because it keeps the output readable.',
      'And it matches the rest of the file.',
    ]);
    expect(expanded.querySelector('.review-comment-resolved-badge')?.textContent).toContain('Resolved');
    expect(expanded.querySelector('[data-review-comment-action="hide-thread"]')?.textContent).toBe(
      'Hide thread',
    );
    // Expanded resolved root exposes Reopen, never Resolve; replies stay editable.
    expect(hasCommentAction(rootId, 'resolve')).toBe(false);
    expect(hasCommentAction(rootId, 'reopen')).toBe(true);
    expect(hasCommentAction(replyId, 'edit')).toBe(true);
    expect(document.activeElement).toBe(threadAction(rootId, 'hide-thread'));

    // Hide thread collapses again and returns focus to Show thread.
    click(threadAction(rootId, 'hide-thread'));
    await settle();
    expect(articles()).toHaveLength(0);
    expect(threadEl(rootId)?.getAttribute('data-review-thread-collapsed')).toBe('true');
    expect(document.activeElement).toBe(threadAction(rootId, 'show-thread'));

    // Reopen from the compact bar → expanded unresolved thread, focus Resolve.
    click(threadAction(rootId, 'reopen'));
    await settle();
    expect(threadEl(rootId)?.getAttribute('data-review-thread-resolved')).toBe('false');
    expect(threadEl(rootId)?.getAttribute('data-review-thread-collapsed')).toBe('false');
    expect(articles()).toHaveLength(3);
    expect(hasCommentAction(rootId, 'resolve')).toBe(true);
    expect(hasCommentAction(rootId, 'reopen')).toBe(false);
    expect(document.activeElement).toBe(commentAction(rootId, 'resolve'));
    expect(stored().find((comment) => comment.id === rootId)).toMatchObject({
      resolved: false,
      resolvedAt: null,
      updatedAt: rootBefore.updatedAt,
    });
    expect(lineButton('new:2').getAttribute('data-review-comment-resolved')).toBe('false');
    expect(lineButton('new:2').getAttribute('aria-label')).toBe('Comment on line 2 — 3 comments');
    expect(commentsBar()?.textContent).toContain('3 comments · 2 replies · Open (1) · Resolved (0)');
    expect(document.activeElement).toBe(commentAction(rootId, 'resolve'));
  });

  it('hides resolved threads, their markers and detached bars with the Show resolved toggle, then restores them', async () => {
    await renderPanel();
    const openRoot = await addComment('new:4', 'open thread');
    const resolvedRoot = await addComment('new:2', 'resolved thread');
    await addReply(resolvedRoot, 'resolved reply');
    click(commentAction(resolvedRoot, 'resolve'));
    await settle();
    // Sanity: collapsed resolved bar + warm open marker.
    expect(threadEl(resolvedRoot)?.getAttribute('data-review-thread-collapsed')).toBe('true');
    expect(lineButton('new:2').getAttribute('data-review-comment-resolved')).toBe('true');
    expect(lineButton('new:4').getAttribute('data-review-comment-resolved')).toBe('false');
    expect(lineButton('new:4').querySelector('[data-review-comment-count]')?.textContent).toBe('1');
    expect(toggleButton().getAttribute('data-review-comment-total')).toBe('3');

    const showToggle = showResolvedToggle();
    expect(showToggle.getAttribute('aria-pressed')).toBe('true');
    expect(showToggle.textContent).toContain('Show resolved');
    expect(container.querySelector('.review-panel')?.getAttribute('data-review-show-resolved')).toBe(
      'true',
    );

    click(showToggle);
    await settle();
    expect(showResolvedToggle().getAttribute('aria-pressed')).toBe('false');
    expect(showResolvedToggle().getAttribute('data-review-show-resolved')).toBe('false');
    expect(container.querySelector('.review-panel')?.getAttribute('data-review-show-resolved')).toBe(
      'false',
    );
    // Resolved bar + marker gone; the line reverts to a quiet add-comment button.
    expect(threadEl(resolvedRoot)).toBeNull();
    expect(articles().map((card) => card.getAttribute('data-review-comment-id'))).toEqual([openRoot]);
    const hiddenMarker = lineButton('new:2');
    expect(hiddenMarker.querySelector('[data-review-comment-count]')).toBeNull();
    expect(hiddenMarker.getAttribute('aria-label')).toBe('Comment on line 2');
    expect(hiddenMarker.getAttribute('data-review-comment-resolved')).toBe('false');
    // Open thread + its warm marker stay.
    expect(lineButton('new:4').querySelector('[data-review-comment-count]')?.textContent).toBe('1');
    expect(threadEl(openRoot)).toBeTruthy();
    // Stored state + summary counts are unchanged by the view filter.
    expect(stored()).toHaveLength(3);
    expect(toggleButton().getAttribute('data-review-comment-total')).toBe('3');
    expect(toggleButton().getAttribute('data-review-thread-open')).toBe('1');
    expect(toggleButton().getAttribute('data-review-thread-resolved')).toBe('1');
    expect(commentsBar()?.textContent).toContain('3 comments · 1 reply · Open (1) · Resolved (1)');
    // Filter state survives a file switch within the same open panel.
    click(q<HTMLButtonElement>(`[data-review-path="src/other.ts"]`));
    await settle();
    expect(showResolvedToggle().getAttribute('aria-pressed')).toBe('false');
    click(q<HTMLButtonElement>(`[data-review-path="${PATH}"]`));
    await settle();
    expect(threadEl(resolvedRoot)).toBeNull();

    // Show resolved back on → the resolved thread returns collapsed + marker restored.
    click(showResolvedToggle());
    await settle();
    expect(showResolvedToggle().getAttribute('aria-pressed')).toBe('true');
    expect(threadEl(resolvedRoot)?.getAttribute('data-review-thread-collapsed')).toBe('true');
    expect(lineButton('new:2').getAttribute('data-review-comment-resolved')).toBe('true');
    expect(lineButton('new:2').querySelector('[data-review-comment-count]')?.textContent).toBe('2');
  });

  it('preserves reply identity, including when hiding and undoing a nested resolved draft', async () => {
    await renderPanel();
    const rootId = await addComment('new:2', 'root');
    const child = await addReply(rootId, 'first');
    click(replyButton(child));
    typeInto(textarea(), 'draft to first');
    const editor = textarea();
    click(replyButton(rootId));
    click(commentAction(rootId, 'resolve'));
    await settle();
    expect(textarea()).toBe(editor);
    expect(composerEl()?.dataset.reviewComposerReplyTo).toBe(child);
    expect(stored()[0]!.resolved).toBe(false);
    click(composerAction('cancel-composer'));
    click(commentAction(rootId, 'resolve'));
    await settle();
    expect(container.querySelector('[data-review-discarded]')).toBeNull();
    click(threadAction(rootId, 'show-thread'));
    click(replyButton(child));
    typeInto(textarea(), 'resolved reply');
    for (const action of ['hide-thread', 'filter']) {
      click(action === 'filter' ? showResolvedToggle() : threadAction(rootId, 'hide-thread'));
      await settle();
      expect(composerEl()).toBeNull();
      click(q<HTMLButtonElement>('[data-review-discarded] button'));
      await settle();
      expect(composerEl()?.dataset.reviewComposerParent).toBe(rootId);
      expect(composerEl()?.dataset.reviewComposerReplyTo).toBe(child);
      expect(textarea().value).toBe('resolved reply');
      expect(document.activeElement).toBe(textarea());
      expect(stored()).toHaveLength(2);
      expect(stored()[0]!.resolved).toBe(true);
      expect(showResolvedToggle().getAttribute('aria-pressed')).toBe('true');
    }
  });

  it('closes a reply composer on a resolved thread when Show resolved hides it', async () => {
    await renderPanel();
    const rootId = await addComment('new:2', 'root');
    await addReply(rootId, 'reply');
    click(commentAction(rootId, 'resolve'));
    await settle();
    click(threadAction(rootId, 'show-thread'));
    await settle();
    // Reply to a reply inside the expanded resolved thread.
    const replyId = stored().find((comment) => comment.parentId === rootId)?.id;
    if (replyId === undefined) throw new Error('missing reply');
    click(replyButton(replyId));
    await settle();
    typeInto(textarea(), 'unsaved reply');
    expect(composerEl()).not.toBeNull();
    expect(composerEl()?.getAttribute('data-review-composer-parent')).toBe(rootId);
    expect(composerEl()?.getAttribute('aria-label')).toBe('Reply to reply on src/app.ts:2');

    click(showResolvedToggle());
    await settle();
    expect(composerEl()).toBeNull();
    expect(threadEl(rootId)).toBeNull();
    expect(stored()).toHaveLength(2);
    expect(stored()[0].resolved).toBe(true);

    // Turning it back on shows the collapsed (unexpanded) bar again.
    click(showResolvedToggle());
    await settle();
    expect(threadEl(rootId)?.getAttribute('data-review-thread-collapsed')).toBe('true');
    expect(threadEl(rootId)?.getAttribute('data-review-thread-resolved')).toBe('true');
  });

  it('allows replying inside an expanded resolved thread and keeps it resolved with an updated reply count', async () => {
    await renderPanel();
    const rootId = await addComment('new:2', 'root question');
    const first = await addReply(rootId, 'first reply');
    click(commentAction(rootId, 'resolve'));
    await settle();
    click(threadAction(rootId, 'show-thread'));
    await settle();

    const second = await addReply(first, 'follow-up inside resolved thread');
    expect(stored().find((comment) => comment.id === second)).toMatchObject({
      parentId: rootId,
      resolved: false,
    });
    expect(stored().find((comment) => comment.id === rootId)).toMatchObject({ resolved: true });
    expect(threadEl(rootId)?.getAttribute('data-review-thread-resolved')).toBe('true');
    expect(threadEl(rootId)?.getAttribute('data-review-thread-collapsed')).toBe('false');
    expect(threadEl(rootId)?.getAttribute('data-review-thread-reply-count')).toBe('2');
    expect(articles()).toHaveLength(3);

    // Collapse again: the summary reflects the new reply count.
    click(threadAction(rootId, 'hide-thread'));
    await settle();
    expect(threadEl(rootId)?.textContent).toContain('2 replies');
    expect(threadEl(rootId)?.getAttribute('data-review-thread-comment-count')).toBe('3');
    expect(document.activeElement).toBe(threadAction(rootId, 'show-thread'));

    // Reload: the resolved thread stays collapsed + persisted with both replies.
    await remount();
    expect(threadEl(rootId)?.getAttribute('data-review-thread-collapsed')).toBe('true');
    expect(threadEl(rootId)?.textContent).toContain('Resolved');
    expect(threadEl(rootId)?.textContent).toContain('2 replies');
    expect(articles()).toHaveLength(0);
    expect(stored()).toHaveLength(3);
    click(threadAction(rootId, 'show-thread'));
    await settle();
    expect(articles()).toHaveLength(3);
  });
});

// ---------------------------------------------------------------------------
// Send to chat root + reply, T49 regression
// ---------------------------------------------------------------------------

describe('ReviewPanel — Send reply to chat + T49 selection quoting (T97)', () => {
  it('quotes a reply with the thread parent excerpt and keeps the root quote unchanged', async () => {
    await renderPanel();
    const rootId = await addComment('new:2', 'Why this prefix?');
    const first = await addReply(rootId, 'It keeps the message readable.');
    const second = await addReply(first, 'And it matches the rest of the file.');

    // Root Send to chat: unchanged T77 draft.
    click(commentAction(rootId, 'quote'));
    expect(onQuote).toHaveBeenLastCalledWith({
      role: 'review-comment',
      text: '  const prefix = "hello";\nComment: Why this prefix?',
      turnId: '',
      messageId: null,
      detail: 'src/app.ts:2',
    });

    // Reply Send to chat: code line + capped parent excerpt + `Reply:` body.
    click(commentAction(first, 'quote'));
    expect(onQuote).toHaveBeenLastCalledWith({
      role: 'review-comment',
      text: [
        '  const prefix = "hello";',
        'Reply to You: Why this prefix?',
        'Reply: It keeps the message readable.',
      ].join('\n'),
      turnId: '',
      messageId: null,
      detail: 'src/app.ts:2 (reply)',
    });
    expect(commentAction(first, 'quote').getAttribute('aria-label')).toBe(
      'Send reply on src/app.ts:2 to chat',
    );
    // A reply to the first reply still quotes the thread root excerpt + its own body.
    click(commentAction(second, 'quote'));
    expect(onQuote).toHaveBeenLastCalledWith({
      role: 'review-comment',
      text: [
        '  const prefix = "hello";',
        'Reply to You: Why this prefix?',
        'Reply: And it matches the rest of the file.',
      ].join('\n'),
      turnId: '',
      messageId: null,
      detail: 'src/app.ts:2 (reply)',
    });
    expect(onQuote).toHaveBeenCalledTimes(3);
  });

  it('keeps T49 diff-selection quoting working with threads and never quotes thread text', async () => {
    await renderPanel();
    const rootId = await addComment('new:2', 'root');
    await addReply(rootId, 'reply body');

    // Select the real diff line (not the thread): the T49 Quote action enables.
    const quoteAction = q<HTMLButtonElement>('[data-testid="review-quote-action"]');
    expect(quoteAction.disabled).toBe(true);
    selectDiffLine('new:2');
    await settle();
    expect(quoteAction.disabled).toBe(false);
    click(quoteAction);
    expect(onQuote).toHaveBeenLastCalledWith(
      expect.objectContaining({ role: 'review', detail: 'src/app.ts:2 (new)' }),
    );
    const draft = vi.mocked(onQuote).mock.calls[0][0] as QuoteDraft;
    expect(draft.text).toBe('  const prefix = "hello";');
    expect(draft.text).not.toContain('root');
    expect(draft.text).not.toContain('reply body');

    // Selecting reply body text never enables the Review quote action.
    const body = q(`[data-review-comment-id="${rootId}"] .review-comment-body`);
    const range = document.createRange();
    range.selectNodeContents(body);
    const selection = window.getSelection();
    selection?.removeAllRanges();
    selection?.addRange(range);
    act(() => {
      document.dispatchEvent(new Event('selectionchange'));
    });
    await settle();
    expect(quoteAction.disabled).toBe(true);
  });
});

// ---------------------------------------------------------------------------
// Counts / toggle / threads after a diff change / v1 migration
// ---------------------------------------------------------------------------

describe('ReviewPanel — thread counts, outdated/detached threads and migration (T97)', () => {
  it('keeps gutter markers + counts while comments are hidden, including replies', async () => {
    await renderPanel();
    const rootId = await addComment('new:2', 'root');
    await addReply(rootId, 'reply');
    click(commentAction(rootId, 'resolve'));
    await settle();
    await addComment('new:4', 'open');

    click(toggleButton());
    await settle();
    expect(threadEl(rootId)).toBeNull();
    expect(articles()).toHaveLength(0);
    // Markers stay: resolved line keeps its muted marker + total count (2);
    // open line keeps its warm marker + count (1).
    expect(lineButton('new:2').querySelector('[data-review-comment-count]')?.textContent).toBe('2');
    expect(lineButton('new:2').getAttribute('data-review-comment-resolved')).toBe('true');
    expect(lineButton('new:4').querySelector('[data-review-comment-count]')?.textContent).toBe('1');
    expect(toggleButton().getAttribute('data-review-comment-total')).toBe('3');
    expect(toggleButton().getAttribute('data-review-thread-open')).toBe('1');
    expect(toggleButton().getAttribute('data-review-thread-resolved')).toBe('1');

    click(toggleButton());
    await settle();
    expect(threadEl(rootId)?.getAttribute('data-review-thread-collapsed')).toBe('true');
    expect(articles().map((card) => card.querySelector('.review-comment-body')?.textContent)).toEqual([
      'open',
    ]);
  });

  it('moves a whole thread (root + replies) together through changed and detached states, keeping counts', async () => {
    await renderPanel();
    const rootId = await addComment('new:2', 'thread on prefix');
    await addReply(rootId, 'reply on prefix');

    // Changed line: both root and reply are flagged changed and stay under new:2.
    const changedDiff = APP_DIFF.replace('  const prefix = "hello";', '  const prefix = "howdy";');
    vi.mocked(reviewChanges).mockResolvedValue(makeReview([{ ...APP_FILE, diff: changedDiff }, OTHER_FILE]));
    click(q<HTMLButtonElement>('button[aria-label="Refresh changes"]'));
    await settle();
    expect(articles()).toHaveLength(2);
    expect(articles().every((card) => card.getAttribute('data-review-comment-status') === 'changed')).toBe(
      true,
    );
    expect(articles().every((card) => card.closest('[data-review-comment-thread="new:2"]') !== null)).toBe(
      true,
    );
    expect(q(`[data-review-comment-thread="new:2"] [data-review-comment-outdated="changed"]`)).toBeTruthy();
    expect(lineButton('new:2').getAttribute('data-review-comment-resolved')).toBe('false');
    expect(lineButton('new:2').querySelector('[data-review-comment-count]')?.textContent).toBe('2');
    expect(
      q('[data-review-diff-comment-total]').getAttribute('data-review-diff-comment-total'),
    ).toBe('2');

    // Line gone: the entire thread moves to the detached section and stays editable.
    const droppedDiff = [
      '--- a/src/app.ts',
      '+++ b/src/app.ts',
      '@@ -1,2 +0,0 @@',
      '-  const prefix = "hello";',
      '-  return `${prefix} ${name}`;',
      '',
    ].join('\n');
    vi.mocked(reviewChanges).mockResolvedValue(makeReview([{ ...APP_FILE, diff: droppedDiff }, OTHER_FILE]));
    click(q<HTMLButtonElement>('button[aria-label="Refresh changes"]'));
    await settle();
    expect(container.querySelector('[data-review-comment-thread="new:2"]')).toBeNull();
    const detached = q('[data-review-comments-detached]');
    expect(detached.textContent).toContain('2 comments aren’t on a line in this diff');
    expect(detached.querySelectorAll('[data-review-comment-id]')).toHaveLength(2);
    expect(
      Array.from(detached.querySelectorAll<HTMLElement>('[data-review-comment-id]')).every(
        (card) => card.getAttribute('data-review-comment-status') === 'detached',
      ),
    ).toBe(true);
    expect(threadEl(rootId)?.getAttribute('data-review-thread-collapsed')).toBe('false');
    // Reply composer still works for a detached thread; counts stay whole.
    const replyId = stored().find((comment) => comment.parentId === rootId)?.id;
    if (replyId === undefined) throw new Error('missing detached reply');
    click(replyButton(rootId));
    await settle();
    typeInto(textarea(), 'detached follow-up');
    click(composerAction('save-comment'));
    await settle();
    expect(stored()).toHaveLength(3);
    expect(detached.textContent).toContain('3 comments aren’t on a line in this diff');
    expect(detached.querySelectorAll('[data-review-comment-id]')).toHaveLength(3);
    expect(toggleButton().getAttribute('data-review-comment-total')).toBe('3');
    expect(toggleButton().getAttribute('data-review-reply-total')).toBe('2');
    // Detached reply keeps the T77 detached edit path.
    click(commentAction(replyId, 'edit'));
    await settle();
    expect(composerEl()?.getAttribute('data-review-composer')).toBe(`edit:${replyId}`);
    expect(q('[data-review-comments-detached]').contains(composerEl())).toBe(true);
    click(composerAction('cancel-composer'));
    await settle();

    // Resolve the detached thread → compact summary bar inside the detached list;
    // Show resolved off hides the whole detached section.
    click(commentAction(rootId, 'resolve'));
    await settle();
    expect(threadEl(rootId)?.getAttribute('data-review-thread-collapsed')).toBe('true');
    expect(detached.textContent).toContain('Resolved');
    expect(detached.querySelectorAll('[data-review-comment-id]')).toHaveLength(0);
    click(showResolvedToggle());
    await settle();
    expect(container.querySelector('[data-review-comments-detached]')).toBeNull();
    expect(toggleButton().getAttribute('data-review-comment-total')).toBe('3');
    click(showResolvedToggle());
    await settle();
    expect(q('[data-review-comments-detached]').textContent).toContain('Resolved');
  });

  it('migrates T77 v1 legacy comments in the UI on first load and saves replies to the v2 record', async () => {
    // T77 raw shape at the legacy key (no parentId/resolved/resolvedAt fields).
    const legacyRoot = {
      id: 'legacy-root',
      workspacePath: WORKSPACE_A,
      sessionId: SESSION_ID,
      source: 'session',
      path: PATH,
      oldPath: null,
      side: 'new',
      line: 2,
      lineText: '  const prefix = "hello";',
      hunkKey: '@@ -1,4 +1,5 @@',
      body: 'legacy comment from T77',
      author: 'You',
      createdAt: 1_000,
      updatedAt: 1_000,
    };
    localStorage.setItem(
      REVIEW_COMMENTS_LEGACY_STORAGE_KEY,
      JSON.stringify({ version: 1, comments: [legacyRoot] }),
    );
    await renderPanel();
    const cards = articles();
    expect(cards).toHaveLength(1);
    expect(cards[0].getAttribute('data-review-comment-id')).toBe('legacy-root');
    expect(cards[0].querySelector('.review-comment-body')?.textContent).toBe(
      'legacy comment from T77',
    );
    expect(hasCommentAction('legacy-root', 'resolve')).toBe(true);
    expect(hasCommentAction('legacy-root', 'reply')).toBe(true);
    expect(lineButton('new:2').querySelector('[data-review-comment-count]')?.textContent).toBe('1');
    // No write happened on load: the legacy key is still the only record.
    expect(localStorage.getItem(REVIEW_COMMENTS_STORAGE_KEY)).toBeNull();
    expect(localStorage.getItem(REVIEW_COMMENTS_LEGACY_STORAGE_KEY)).not.toBeNull();

    // First reply write migrates to the v2 key and removes the legacy record.
    const replyId = await addReply('legacy-root', 'reply after migration');
    expect(localStorage.getItem(REVIEW_COMMENTS_LEGACY_STORAGE_KEY)).toBeNull();
    const raw = JSON.parse(localStorage.getItem(REVIEW_COMMENTS_STORAGE_KEY) ?? 'null');
    expect(raw.version).toBe(REVIEW_COMMENTS_VERSION);
    expect(raw.version).toBe(2);
    expect(raw.comments).toHaveLength(2);
    expect(raw.comments[0]).toMatchObject({
      id: 'legacy-root',
      body: 'legacy comment from T77',
      parentId: null,
      resolved: false,
      resolvedAt: null,
    });
    expect(raw.comments[1]).toMatchObject({
      id: replyId,
      parentId: 'legacy-root',
      body: 'reply after migration',
    });
    // Reload renders the migrated thread.
    await remount();
    expect(articles()).toHaveLength(2);
    expect(threadEl('legacy-root')?.getAttribute('data-review-thread-reply-count')).toBe('1');
    expect(stored().map((comment) => comment.id)).toEqual(['legacy-root', replyId]);
  });

  it('keeps thread counts while a file is collapsed and restores the thread on expand (T92 regression)', async () => {
    await renderPanel();
    const rootId = await addComment('new:2', 'root on first file');
    await addReply(rootId, 'reply on first file');
    click(q<HTMLButtonElement>('[data-testid="review-collapse-file"]'));
    await settle();
    expect(container.querySelector('.review-diff-view')).toBeNull();
    expect(container.querySelector('.review-collapsed')?.textContent).toContain(
      '2 comments on this file',
    );
    expect(
      q('[data-review-diff-comment-total]').getAttribute('data-review-diff-comment-total'),
    ).toBe('2');
    expect(
      q(`[data-review-path="${PATH}"] [data-review-file-comment-count]`).getAttribute(
        'data-review-file-comment-count',
      ),
    ).toBe('2');
    expect(toggleButton().getAttribute('data-review-comment-total')).toBe('2');
    click(q<HTMLButtonElement>('[data-testid="review-collapse-file"]'));
    await settle();
    expect(articles()).toHaveLength(2);
    expect(threadEl(rootId)?.getAttribute('data-review-thread-reply-count')).toBe('1');
  });
});

it('retains a single range thread through replies, quotes, resolve and visibility changes', async () => {
  await renderPanel();
  await openComposer('new:3');
  pressKey(lineButton('new:2'), 'Enter', { shiftKey: true });
  typeInto(textarea(), 'why both?');
  click(composerAction('save-comment'));
  await settle();
  const [note] = stored();
  const reply = await addReply(note.id, 'because');
  expect(stored()[1]).toMatchObject({ line: 2, endLine: 3, lineText: note.lineText });
  expect(qa('[data-review-range="saved"]')).toHaveLength(2);
  expect(qa('[data-review-comment-thread]')).toHaveLength(1);
  click(commentAction(reply, 'quote'));
  expect(onQuote).toHaveBeenCalledWith(expect.objectContaining({
    detail: 'src/app.ts:2–3 (reply)', text: note.lineText + '\nReply to You: why both?\nReply: because',
  }));
  click(commentAction(note.id, 'resolve'));
  await settle();
  expect(qa('[data-review-range="saved"]')).toHaveLength(2);
  click(showResolvedToggle());
  expect(qa('[data-review-range="saved"]')).toHaveLength(0);
  click(showResolvedToggle());
  expect(qa('[data-review-range="saved"]')).toHaveLength(2);
});
