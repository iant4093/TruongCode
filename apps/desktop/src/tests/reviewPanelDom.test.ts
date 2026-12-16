// @vitest-environment jsdom
// T61 DOM tests for the Review drawer: the header Expand / Restore toggle
// (aria-pressed, labels, slot class), Esc exits expanded before closing,
// closing and session switches reset expanded, and T49 diff quote selection
// keeps working in the expanded state. Layout containment itself (no off-screen
// clipping, internal diff scroll) is covered by the Playwright QA pass.
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ReviewPanel, type ReviewPanelProps } from '../components/ReviewPanel';
import type { ReviewFile, SessionReview } from '../contract';
import { normalizeQuoteDetail, type QuoteDraft } from '../lib/messageQuotes';

vi.mock('../contract', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../contract')>();
  return { ...actual, reviewSession: vi.fn() };
});
import { reviewSession } from '../contract';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const SESSION_ID = '11111111-1111-4111-8111-111111111111';
const LONG_PATH = `apps/desktop/src/features/review/${'deeply-nested-folder/'.repeat(4)}ComponentWithAnExtremelyLongDescriptiveName.tsx`;
const LONG_LINE = `export const payload = "${'x'.repeat(320)}";`;
const MODIFIED_DIFF = [
  `--- a/${LONG_PATH}`,
  `+++ b/${LONG_PATH}`,
  '@@ -1,3 +1,3 @@',
  ' import { review } from "./review";',
  '-export const payload = "old";',
  `+${LONG_LINE}`,
  ' export default review;',
  '',
].join('\n');

function reviewFile(
  path: string,
  status: ReviewFile['status'],
  diff: string,
  additions: number,
  deletions: number,
): ReviewFile {
  return { path, status, additions, deletions, diff, binary: false, truncated: false };
}

const FILES: ReviewFile[] = [
  reviewFile(LONG_PATH, 'modified', MODIFIED_DIFF, 1, 1),
  ...Array.from({ length: 12 }, (_, index) => {
    const path = `packages/workspace/${'segment-'.repeat(10)}file-${index + 1}.ts`;
    return reviewFile(
      path,
      'added',
      [`--- /dev/null`, `+++ b/${path}`, '@@ -0,0 +1 @@', `+export const n${index + 1} = ${index + 1};`, ''].join(
        '\n',
      ),
      1,
      0,
    );
  }),
  reviewFile(
    'src/legacy/removed.ts',
    'deleted',
    ['--- a/src/legacy/removed.ts', '+++ /dev/null', '@@ -1 +0,0 @@', '-export const gone = true;', ''].join('\n'),
    0,
    1,
  ),
];

const REVIEW: SessionReview = {
  session_id: SESSION_ID,
  baseline: { snapshot_id: 'snap-1', created_at: 1_700_000_000_000, snapshots: 3 },
  files: FILES,
  totals: {
    files: FILES.length,
    additions: FILES.reduce((sum, file) => sum + file.additions, 0),
    deletions: FILES.reduce((sum, file) => sum + file.deletions, 0),
    truncated: false,
  },
};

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

async function renderPanel(overrides: Partial<ReviewPanelProps> = {}): Promise<void> {
  props = {
    open: true,
    sessionId: SESSION_ID,
    refreshKey: 0,
    shortcut: '⌥⌘B',
    onClose,
    onQuote,
    ...overrides,
  };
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

function slot(): HTMLElement {
  const node = container.querySelector<HTMLElement>('.review-slot');
  if (node === null) throw new Error('Missing .review-slot');
  return node;
}

function action(label: string): HTMLButtonElement {
  const node = container.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`);
  if (node === null) throw new Error(`Missing review action ${label}`);
  return node;
}

function expandButton(): HTMLButtonElement {
  const node = container.querySelector<HTMLButtonElement>('[data-testid="review-expand-action"]');
  if (node === null) throw new Error('Missing review expand button');
  return node;
}

function pressEscape(target: HTMLElement): void {
  act(() => {
    target.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
  });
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

beforeEach(() => {
  vi.mocked(reviewSession).mockReset();
  vi.mocked(reviewSession).mockResolvedValue(REVIEW);
  onClose = vi.fn();
  onQuote = vi.fn();
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  window.getSelection()?.removeAllRanges();
  vi.clearAllMocks();
});

describe('ReviewPanel — contained drawer + Expand / Restore (T61)', () => {
  it('renders long paths and a long diff line with every header action available', async () => {
    await renderPanel();
    expect(reviewSession).toHaveBeenCalledWith(SESSION_ID);
    expect(container.querySelectorAll('.review-row')).toHaveLength(FILES.length);
    expect(container.querySelector('.review-groups')).toBeTruthy();
    expect(container.querySelector('.review-diff-pane')).toBeTruthy();

    const firstRow = container.querySelector<HTMLElement>('.review-row');
    expect(firstRow?.querySelector('.review-row-path')?.textContent).toBe(LONG_PATH);
    expect(firstRow?.getAttribute('title')).toBe(LONG_PATH);
    expect(container.querySelector('.review-diff-path')?.textContent).toBe(LONG_PATH);
    const addedText = Array.from(container.querySelectorAll('.review-diff .diff-text'));
    expect(addedText.some((node) => node.textContent === LONG_LINE)).toBe(true);

    // Quote, Refresh, Expand and Close stay present in the header.
    expect(action('Quote selection')).toBeTruthy();
    expect(action('Refresh changes')).toBeTruthy();
    expect(action('Close review')).toBeTruthy();
    const expand = expandButton();
    expect(expand.getAttribute('aria-label')).toBe('Expand review');
    expect(expand.getAttribute('aria-pressed')).toBe('false');
    expect(slot().classList.contains('is-expanded')).toBe(false);
    expect(slot().getAttribute('data-review-expanded')).toBe('false');
  });

  it('Expand widens the slot to full workspace width, Restore collapses it, and Esc exits expand before closing', async () => {
    await renderPanel();
    act(() => expandButton().click());
    expect(slot().classList.contains('is-expanded')).toBe(true);
    expect(slot().getAttribute('data-review-expanded')).toBe('true');
    expect(slot().classList.contains('is-open')).toBe(true);
    expect(expandButton().getAttribute('aria-label')).toBe('Restore review');
    expect(expandButton().getAttribute('aria-pressed')).toBe('true');
    // The other header actions are still there in the expanded state.
    expect(action('Quote selection')).toBeTruthy();
    expect(action('Refresh changes')).toBeTruthy();
    expect(action('Close review')).toBeTruthy();

    // Restore via the toggle returns to the contained drawer.
    act(() => expandButton().click());
    expect(slot().classList.contains('is-expanded')).toBe(false);
    expect(expandButton().getAttribute('aria-label')).toBe('Expand review');

    // Esc while inside the drawer exits expand first and does not close.
    act(() => expandButton().click());
    expect(slot().classList.contains('is-expanded')).toBe(true);
    pressEscape(expandButton());
    expect(slot().classList.contains('is-expanded')).toBe(false);
    expect(slot().classList.contains('is-open')).toBe(true);
    expect(onClose).not.toHaveBeenCalled();

    // A second Esc closes the review.
    pressEscape(expandButton());
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it('resets expanded on close, on reopen and when the session changes', async () => {
    await renderPanel();
    act(() => expandButton().click());
    expect(slot().classList.contains('is-expanded')).toBe(true);

    await rerender({ open: false });
    expect(slot().getAttribute('data-review-expanded')).toBe('false');
    expect(slot().classList.contains('is-expanded')).toBe(false);
    expect(expandButton().getAttribute('aria-label')).toBe('Expand review');

    await rerender({ open: true });
    expect(slot().classList.contains('is-expanded')).toBe(false);

    act(() => expandButton().click());
    expect(slot().classList.contains('is-expanded')).toBe(true);
    await rerender({ sessionId: '22222222-2222-4222-8222-222222222222' });
    expect(slot().classList.contains('is-expanded')).toBe(false);
    expect(slot().getAttribute('data-review-expanded')).toBe('false');
    expect(expandButton().getAttribute('aria-label')).toBe('Expand review');
  });

  it('keeps T49 quote selection working after expanding the drawer', async () => {
    await renderPanel();
    const quote = action('Quote selection');
    expect(quote.disabled).toBe(true);

    const line = Array.from(container.querySelectorAll('.review-diff .diff-text')).find(
      (node) => node.textContent === LONG_LINE,
    );
    if (line?.firstChild == null) throw new Error('Missing diff text node');
    selectTextNode(line.firstChild);
    expect(action('Quote selection').disabled).toBe(false);

    act(() => expandButton().click());
    expect(slot().classList.contains('is-expanded')).toBe(true);
    // The selection lives in the same DOM nodes, so the quote action stays live.
    expect(action('Quote selection').disabled).toBe(false);

    act(() => action('Quote selection').click());
    expect(onQuote).toHaveBeenCalledTimes(1);
    expect(onQuote).toHaveBeenCalledWith({
      role: 'review',
      text: LONG_LINE,
      turnId: '',
      messageId: null,
      detail: normalizeQuoteDetail(LONG_PATH),
    });
    expect(action('Quote selection').disabled).toBe(true);
    expect(onClose).not.toHaveBeenCalled();
  });

  it('Close still calls onClose from the header in the expanded state', async () => {
    await renderPanel();
    act(() => expandButton().click());
    act(() => action('Close review').click());
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});
