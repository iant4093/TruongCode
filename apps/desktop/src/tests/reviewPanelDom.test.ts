// @vitest-environment jsdom
// T61 DOM tests for the Review drawer — updated for T72, where Review is the
// **Review** tab of the unified Workspace dock: the toolbar Expand / Restore
// toggle (aria-pressed, labels, `is-expanded`), Esc exits expanded before
// closing, closing and session switches reset expanded, controlled
// `expanded`/`onExpandedChange` hand the full-width state to the dock, and T49
// diff quote selection keeps working in the expanded state. The dock itself
// (tab strip, close, width) is covered by workspaceDockDom.test.ts and the
// Playwright QA pass.
//
// T68 adds source switching tests: Session default, Uncommitted/Branch fetch
// arguments, base selection, per-source empty/error copy, non-Git disabled
// states, Retry on the selected source, stale-response dropping and reset on
// close/reopen/session change.
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { getContextMenuRequest, hideContextMenu } from '../components/ContextMenu';
import { ReviewPanel, type ReviewPanelProps } from '../components/ReviewPanel';
import { REVIEW_WRAP_KEY } from '../lib/reviewLayout';
import type { ReviewFile, SessionReview } from '../contract';
import { effectiveKeymap } from '../lib/keymap';
import { normalizeQuoteDetail, type QuoteDraft } from '../lib/messageQuotes';
import { stateFromSnapshot } from '../lib/workbench';
import { assistantMessage, snapshot, toolCallPart, toolMessage, toolResultPart, userMessage } from './fixtures';

vi.mock('../contract', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../contract')>();
  return { ...actual, reviewSession: vi.fn(), reviewChanges: vi.fn(), readReviewImage: vi.fn() };
});
import { readReviewImage, reviewChanges } from '../contract';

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
  const node = container.querySelector<HTMLElement>('.review-panel');
  if (node === null) throw new Error('Missing .review-panel');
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

/**
 * T92: select a whole `.diff-text` line. Highlighted lines render token
 * `<span>` children instead of one text node, so select the element's
 * contents rather than assuming `firstChild` is a text node.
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

beforeEach(() => {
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
  window.getSelection()?.removeAllRanges();
  vi.clearAllMocks();
});

describe('ReviewPanel diff navigation', () => {
  const pane = () => container.querySelector<HTMLElement>('.review-diff-pane')!;
  const current = () => pane().dataset.reviewPath;

  function arrow(key: string, target = pane(), extra: KeyboardEventInit = {}, altGraph = false) {
    const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key, ...extra });
    if (altGraph) Object.defineProperty(event, 'getModifierState', { value: (mod: string) => mod === 'AltGraph' });
    act(() => { target.dispatchEvent(event); });
    return event.defaultPrevented;
  }


  const filter = () => container.querySelector<HTMLInputElement>('.review-path-filter input')!;
  const list = () => container.querySelector<HTMLElement>('.review-groups')!;
  const visible = () => Array.from(list().querySelectorAll<HTMLElement>('.review-row'), (row) => row.dataset.reviewPath);
  const previous = () => action('Previous changed file');
  const next = () => action('Next changed file');

  function type(value: string, field: HTMLInputElement | HTMLTextAreaElement = filter()) {
    act(() => {
      field.focus();
      const proto = field instanceof HTMLInputElement ? HTMLInputElement.prototype : HTMLTextAreaElement.prototype;
      Object.getOwnPropertyDescriptor(proto, 'value')!.set!.call(field, value);
      field.dispatchEvent(new Event('input', { bubbles: true }));
    });
  }

  it.each(['ArrowDown', 'ArrowUp', 'Home', 'End'])(
    'keeps Enter and Shift+Enter on the visible file after a row click and %s', async key => {
      const insert = vi.fn();
      const prepare = vi.fn(() => ({ card: container, current: () => true, insert }));
      await renderPanel({ workspacePath: '/project', prepareMention: prepare });
      const files = visible();
      const index = key === 'ArrowDown' ? 3 : key === 'ArrowUp' ? 1 : key === 'Home' ? 0 : files.length - 1;
      const target = files[index]!;
      const clicked = list().querySelectorAll<HTMLButtonElement>('.review-row')[2]!;
      act(() => { clicked.focus(); clicked.click(); });
      expect(current()).toBe(files[2]);
      const focused = () => document.activeElement as HTMLElement;
      expect(arrow(key, focused())).toBe(true);
      expect(current()).toBe(target);
      expect(focused()).toBe(list());
      expect(document.getElementById(list().getAttribute('aria-activedescendant')!)?.dataset.reviewPath).toBe(target);
      expect(clicked.getAttribute('aria-selected')).toBe('false');
      expect(arrow('Enter', focused(), { shiftKey: true })).toBe(target !== 'src/legacy/removed.ts');
      if (target === 'src/legacy/removed.ts') {
        expect(prepare).not.toHaveBeenCalled();
        expect(insert).not.toHaveBeenCalled();
      } else {
        expect(prepare).toHaveBeenCalledExactlyOnceWith('review', '/project', target);
        expect(insert).toHaveBeenCalledOnce();
      }
      expect(arrow('Enter', focused())).toBe(true);
      expect(focused()).toBe(pane());
      expect(current()).toBe(target);
      expect(reviewChanges).toHaveBeenCalledOnce();
    },
  );

  it('uses the live filtered file order and ignores stale row mentions after reordering', async () => {
    const insert = vi.fn();
    const prepare = vi.fn(() => ({ card: container, current: () => true, insert }));
    await renderPanel({ workspacePath: '/project', prepareMention: prepare });
    const row = (index: number) => list().querySelectorAll<HTMLButtonElement>('.review-row')[index]!;
    const stale = row(1);
    act(() => { stale.focus(); stale.click(); });
    expect(current()).toBe(FILES[1]!.path);
    vi.mocked(reviewChanges).mockResolvedValue({ ...REVIEW, files: [FILES[3]!, FILES[1]!, FILES[2]!, FILES[0]!] });
    await rerender({ refreshKey: 1 });
    type('packages');
    const live = row(1);
    expect(visible()).toEqual([FILES[3]!.path, FILES[1]!.path, FILES[2]!.path]);
    act(() => { live.focus(); live.click(); });
    expect(arrow('ArrowDown', document.activeElement as HTMLElement, { isComposing: true })).toBe(false);
    expect(arrow('ArrowUp', document.activeElement as HTMLElement, { keyCode: 229 })).toBe(false);
    expect(arrow('End', document.activeElement as HTMLElement, {}, true)).toBe(false);
    expect(current()).toBe(FILES[1]!.path);
    expect(arrow('ArrowUp', document.activeElement as HTMLElement)).toBe(true);
    expect(current()).toBe(FILES[3]!.path);
    expect(document.activeElement).toBe(list());
    arrow('Enter', stale, { shiftKey: true });
    arrow('Enter', live, { shiftKey: true });
    expect(insert).not.toHaveBeenCalled();
    expect(arrow('Enter', list(), { shiftKey: true })).toBe(true);
    expect(prepare).toHaveBeenCalledExactlyOnceWith('review', '/project', FILES[3]!.path);
    expect(insert).toHaveBeenCalledOnce();
    expect(reviewChanges).toHaveBeenCalledTimes(2);
  });

  it.each(['click', 'Home', 'End'])('starts a different diff at the first change on %s after a delayed review', async via => {
    let release!: (value: SessionReview) => void;
    vi.mocked(reviewChanges).mockReturnValueOnce(new Promise(done => { release = done; }));
    await renderPanel();
    expect(list()).toBeNull();
    await act(async () => release(REVIEW));
    const files = visible();
    const row = (index: number) => list().querySelectorAll<HTMLButtonElement>('.review-row')[index]!;
    act(() => row(2).click());
    const body = pane();
    body.scrollLeft = -36;
    body.scrollTop = 708;
    slot().scrollTop = 12;
    act(() => row(2).click());
    expect(current()).toBe(files[2]);
    expect([body.scrollLeft, body.scrollTop]).toEqual([-36, 708]);
    if (via === 'click') act(() => row(1).click());
    else {
      list().focus();
      expect(arrow(via, list())).toBe(true);
    }
    expect(current()).toBe(files[via === 'click' ? 1 : via === 'Home' ? 0 : files.length - 1]);
    expect([pane().scrollLeft, pane().scrollTop]).toEqual([0, 0]);
    expect(slot().scrollTop).toBe(12);
    expect(reviewChanges).toHaveBeenCalledOnce();
  });

  it.each([90, 100, 110, 120])('reveals only the clipped edge of keyboard choices at %i percent zoom', async percent => {
    await renderPanel();
    const scale = percent / 100;
    const rounding = percent === 100 ? 0 : 1;
    const area = list();
    const rows = Array.from(area.querySelectorAll<HTMLButtonElement>('.review-row'));
    const top = 34;
    const bottom = top + 140 * scale;
    area.getBoundingClientRect = () => new DOMRect(0, top, 400 * scale, 140 * scale);
    Object.defineProperty(area, 'currentCSSZoom', { value: scale });
    const position = (row: HTMLElement, y: number) => {
      row.getBoundingClientRect = () => new DOMRect(0, y, 350 * scale, 26 * scale);
    };
    const state = () => [area.scrollTop, area.scrollLeft, slot().scrollTop];
    area.focus();
    area.scrollTop = 120;
    area.scrollLeft = 13;
    slot().scrollTop = 45;
    position(rows[1]!, top + 8 * scale);
    expect(arrow('ArrowDown', area)).toBe(true);
    expect(state()).toEqual([120, 13, 45]);
    position(rows[2]!, bottom - (26 - 14.4) * scale);
    expect(arrow('ArrowDown', area)).toBe(true);
    expect(state()).toEqual([135 + rounding, 13, 45]);
    position(rows[1]!, top - 9.2 * scale);
    expect(arrow('ArrowUp', area)).toBe(true);
    expect(state()).toEqual([125, 13, 45]);
    position(rows.at(-1)!, bottom + (204.6 - 26) * scale);
    expect(arrow('End', area)).toBe(true);
    expect(state()).toEqual([330 + rounding, 13, 45]);
    position(rows[0]!, top - 301.1 * scale);
    expect(arrow('Home', area)).toBe(true);
    expect(state()).toEqual([28, 13, 45]);
    expect(document.activeElement).toBe(area);
    expect(current()).toBe(LONG_PATH);
    expect(reviewChanges).toHaveBeenCalledOnce();
  });

  describe('Find during a Review resize', () => {
    afterEach(() => { vi.unstubAllGlobals(); });

    async function trackedHit() {
      await renderPanel();
      const diff = pane();
      const panel = slot();
      diff.style.overflowY = 'auto';
      const lines = diff.querySelector<HTMLElement>('.diff-lines')!;
      const heading = diff.querySelector<HTMLElement>('.review-diff-head')!;
      const disconnected = vi.fn();
      let notify: () => void;
      vi.stubGlobal('ResizeObserver', class {
        constructor(private readonly resize: () => void) {}
        observe(node: HTMLElement) { if (node === heading) notify = this.resize; }
        disconnect() { disconnected(); }
      });
      act(() => action('Find in changes').click());
      const input = panel.querySelector<HTMLInputElement>('.review-find-bar input')!;
      type('old', input);
      const mark = diff.querySelector<HTMLElement>('[data-review-current]')!;
      let width = 500;
      let height = 300;
      for (const node of [panel, diff]) {
        Object.defineProperties(node, { offsetHeight: { get: () => height }, clientHeight: { get: () => height } });
        node.getBoundingClientRect = () => new DOMRect(0, 0, width * 1.2, height * 1.2);
      }
      Object.defineProperty(heading, 'offsetHeight', { value: 30 });
      Object.defineProperty(panel.querySelector('.review-find-bar')!, 'offsetHeight', { value: 36 });
      Object.defineProperties(lines, { clientWidth: { get: () => width }, scrollWidth: { value: 900 } });
      lines.getBoundingClientRect = () => new DOMRect(0, 36, width * 1.2, 600);
      mark.getBoundingClientRect = () => new DOMRect((340 - lines.scrollLeft) * 1.2,
        (230 - (diff.style.overflowY === 'visible' ? panel : diff).scrollTop) * 1.2, 36, 24);
      const resize = (w: number, h: number) => {
        width = w;
        height = h;
        act(() => notify());
      };
      resize(width, height);
      return { input, diff, panel, lines, mark, resize, disconnected };
    }

    it('keeps a visible occurrence in view at 120% and respects scrolling away on either axis until Enter', async () => {
      const { input, diff, panel, lines, resize } = await trackedHit();
      resize(215, 170);
      expect(diff.scrollTop).toBeCloseTo(140);
      expect(lines.scrollLeft).toBeCloseTo(247.5);
      resize(290, 210);
      expect(diff.scrollTop).toBeCloseTo(140);
      expect(lines.scrollLeft).toBeCloseTo(247.5);
      lines.scrollLeft = 0;
      lines.dispatchEvent(new Event('scroll'));
      resize(210, 150);
      expect(lines.scrollLeft).toBe(0);
      expect(arrow('Enter', input)).toBe(true);
      expect(lines.scrollLeft).toBeCloseTo(250);
      diff.scrollTop = 0;
      diff.dispatchEvent(new Event('scroll'));
      resize(205, 140);
      expect(diff.scrollTop).toBe(0);
      expect(arrow('Enter', input)).toBe(true);
      expect(diff.scrollTop).toBeCloseTo(155);
      expect(document.activeElement).toBe(input);
      expect([panel.scrollTop, diff.scrollLeft]).toEqual([0, 0]);
    });

    it('uses both compact sticky headers, respects a selection and retires observers on file change', async () => {
      const { diff, panel, mark, resize, disconnected } = await trackedHit();
      next().focus();
      diff.style.overflowY = 'visible';
      resize(215, 170);
      expect(panel.scrollTop).toBeCloseTo(122);
      expect(diff.scrollTop).toBe(0);
      expect(document.activeElement).toBe(next());
      selectDiffLine(mark.closest('.diff-text')!);
      resize(195, 82);
      expect(panel.scrollTop).toBeCloseTo(122);
      expect(document.getSelection()?.toString()).toBe('export const payload = "old";');
      act(() => next().click());
      expect(disconnected).toHaveBeenCalled();
      expect(mark.isConnected).toBe(false);
      expect(panel.querySelector('.review-find-bar')).toBeNull();
      panel.scrollTop = 8;
      resize(182, 75);
      expect(panel.scrollTop).toBe(8);
      expect(reviewChanges).toHaveBeenCalledOnce();
    });
  });

  describe('native Review selection during a resize', () => {
    afterEach(() => { vi.unstubAllGlobals(); });

    async function selectedRange(drag = false) {
      await renderPanel();
      const diff = pane();
      diff.style.overflowY = 'auto';
      diff.focus();
      let height = 300;
      Object.defineProperties(diff, { offsetHeight: { get: () => height }, clientHeight: { get: () => height } });
      diff.getBoundingClientRect = () => new DOMRect(0, 0, 500, height);
      const lines = diff.querySelector<HTMLElement>('.diff-lines')!;
      lines.getBoundingClientRect = () => new DOMRect(0, 30, 500, 600);
      const heading = diff.querySelector<HTMLElement>('.review-diff-head')!;
      Object.defineProperty(heading, 'offsetHeight', { value: 30 });
      const disconnect = vi.fn();
      let notify: (() => void) | undefined;
      vi.stubGlobal('ResizeObserver', class {
        constructor(private readonly resize: () => void) {}
        observe(node: HTMLElement) { if (node === heading) notify = this.resize; }
        disconnect() { disconnect(); }
      });
      const text = document.createTreeWalker(lines.querySelector('.diff-text')!, NodeFilter.SHOW_TEXT, {
        acceptNode: node => (node.textContent?.length ?? 0) >= 5 ? NodeFilter.FILTER_ACCEPT : NodeFilter.FILTER_SKIP,
      }).nextNode()!;
      if (drag) act(() => {
        text.parentElement!.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, button: 0 }));
      });
      const selection = document.getSelection()!;
      selection.setBaseAndExtent(text, 5, text, 1);
      const source = selection.getRangeAt(0);
      const clone = source.cloneRange.bind(source);
      source.cloneRange = () => {
        const point = clone();
        point.getBoundingClientRect = () => new DOMRect(100, 215 - diff.scrollTop, 0, 18);
        return point;
      };
      act(() => { document.dispatchEvent(new Event('selectionchange')); });
      const resize = (h: number) => {
        height = h;
        act(() => notify?.());
      };
      return { diff, resize, text, selection, disconnect, observing: () => !!notify };
    }

    it('follows only the previously visible focus endpoint, respects a manual scroll and retires on file switch', async () => {
      const { diff, resize, text, selection, disconnect } = await selectedRange();
      expect(diff.scrollTop).toBe(0);
      resize(160);
      expect(diff.scrollTop).toBe(129);
      expect(document.activeElement).toBe(diff);
      expect(selection.anchorNode).toBe(text);
      expect(selection.focusNode).toBe(text);
      expect([selection.anchorOffset, selection.focusOffset]).toEqual([5, 1]);
      diff.scrollTop = 0;
      diff.dispatchEvent(new Event('scroll'));
      resize(138);
      expect(diff.scrollTop).toBe(0);
      act(() => next().click());
      expect(disconnect).toHaveBeenCalled();
      diff.scrollTop = 14;
      resize(118);
      expect(diff.scrollTop).toBe(14);
    });

    it('waits for pointer release and cancels when the selection or keyboard owner changes', async () => {
      const { diff, resize, selection, disconnect, observing } = await selectedRange(true);
      expect(observing()).toBe(false);
      act(() => { window.dispatchEvent(new Event('pointerup')); });
      expect(observing()).toBe(true);
      next().focus();
      expect(disconnect).toHaveBeenCalled();
      resize(160);
      expect(diff.scrollTop).toBe(0);
      expect(document.activeElement).toBe(next());
      selection.removeAllRanges();
      act(() => { document.dispatchEvent(new Event('selectionchange')); });
      expect(disconnect).toHaveBeenCalled();
      resize(119);
      expect(diff.scrollTop).toBe(0);
    });
  });

  it('remembers an explicit choice by path across closes and remounts without restoring filters or Find', async () => {
    const owner = { workspacePath: '/project', sessionCreatedAt: 14, fileMemory: new Map() };
    await renderPanel(owner);
    act(() => next().click());
    const picked = FILES[1]!.path;
    expect(current()).toBe(picked);
    type('legacy');
    expect(visible()).not.toContain(picked);
    await rerender({ open: false });
    vi.mocked(reviewChanges).mockResolvedValue({ ...REVIEW, files: [...FILES].reverse() });
    await rerender({ open: true });
    expect(filter().value).toBe('');
    expect(current()).toBe(picked);
    expect(list().querySelector('.review-row[aria-selected="true"]')?.getAttribute('data-review-path')).toBe(picked);
    act(() => action('Find in changes').click());
    type('payload', container.querySelector<HTMLInputElement>('.review-find-bar input')!);
    expect(current()).toBe(LONG_PATH);
    act(() => root.unmount());
    root = createRoot(container);
    await renderPanel(owner);
    expect(current()).toBe(picked);
    expect(container.querySelector('.review-find-bar')).toBeNull();
    expect(reviewChanges).toHaveBeenCalledTimes(3);
  });

  it('lets a timeline jump win without replacing the remembered path or lending it to a missing change', async () => {
    const workspace = '/project';
    await renderPanel({ workspacePath: workspace, sessionCreatedAt: 7, fileMemory: new Map() });
    act(() => next().click());
    const picked = current();
    const anchor = document.createElement('button');
    const change = {
      workspace, sessionId: SESSION_ID, anchor,
      target: { kind: 'change' as const, side: 'old' as const, text: 'export const payload = "old";', line: 2, path: LONG_PATH },
    };
    await rerender({ change });
    expect(current()).toBe(LONG_PATH);
    expect(pane().querySelector('[data-review-change]')).not.toBeNull();
    await rerender({ change: { ...change, target: { ...change.target, text: 'missing' } } });
    expect(container.textContent).toContain('Couldn’t identify this change');
    expect(current()).toBeUndefined();
    await rerender({ open: false, change: undefined });
    await rerender({ open: true });
    expect(current()).toBe(picked);
    expect(reviewChanges).toHaveBeenCalledTimes(4);
  });

  it('does not consume a saved choice on cancellation or a late stale list, but drops one missing on a fresh result', async () => {
    await renderPanel({ workspacePath: 'C:/Apps/Repo', sessionCreatedAt: 3, fileMemory: new Map() });
    act(() => next().click());
    const picked = current();
    await rerender({ open: false });
    let release!: (review: SessionReview) => void;
    vi.mocked(reviewChanges).mockReturnValueOnce(new Promise(done => { release = done; }));
    await rerender({ open: true });
    await rerender({ open: false });
    const missing = { ...REVIEW, files: [FILES[0]!] };
    release(missing);
    await settle();
    await rerender({ open: true });
    expect(current()).toBe(picked);
    vi.mocked(reviewChanges).mockResolvedValueOnce(missing);
    await rerender({ refreshKey: 1 });
    expect(current()).toBe(LONG_PATH);
    await rerender({ open: false });
    await rerender({ open: true });
    expect(current()).toBe(LONG_PATH);
  });

  it('scopes choices to each chat and resets Git before fetching a different owner, including UUID reuse', async () => {
    vi.mocked(reviewChanges).mockImplementation(async (source = 'session', base, sessionId) => ({
      ...gitReview({ source, base: base ?? null, files: FILES }), session_id: sessionId!,
    }));
    const other = '22222222-2222-4222-8222-222222222222';
    await renderPanel({ workspacePath: '/project', sessionCreatedAt: 1, fileMemory: new Map() });
    act(() => next().click());
    const first = current();
    act(() => sourceTab('uncommitted').click());
    await settle();
    await rerender({ sessionId: other, sessionCreatedAt: 2 });
    expect(reviewChanges).toHaveBeenCalledTimes(3);
    expect(reviewChanges).toHaveBeenLastCalledWith('session', null, other);
    expect(current()).toBe(LONG_PATH);
    act(() => previous().click());
    const second = current();
    expect(second).not.toBe(first);
    await rerender({ sessionId: SESSION_ID, sessionCreatedAt: 1 });
    expect(current()).toBe(first);
    await rerender({ sessionId: other, sessionCreatedAt: 2 });
    expect(current()).toBe(second);
    act(() => container.querySelector<HTMLButtonElement>('[data-review-comment-button]')!.click());
    type('prior owner', container.querySelector<HTMLTextAreaElement>('.review-comment-input')!);
    await rerender({ sessionCreatedAt: 3 });
    expect(current()).toBe(LONG_PATH);
    expect(container.querySelector('.review-comment-input, [data-review-discarded]')).toBeNull();
    await rerender({ sessionCreatedAt: 2 });
    expect(current()).toBe(LONG_PATH);
    await rerender({ sessionId: SESSION_ID, sessionCreatedAt: 1 });
    expect(current()).toBe(first);
    expect(reviewChanges).toHaveBeenCalledTimes(8);
  });

  it('restores separate branch bases and whitespace views without selecting a source on its own', async () => {
    vi.mocked(reviewChanges).mockImplementation(async (source = 'session', base, _, whitespace = false) =>
      gitReview({ source, files: FILES, base: source === 'branch' ? base ?? 'main' : null, ignore_whitespace: whitespace }));
    await renderPanel({ workspacePath: '/project', sessionCreatedAt: 2, fileMemory: new Map() });
    const toggle = async () => {
      act(() => container.querySelector<HTMLInputElement>('[data-testid="review-ignore-whitespace"]')!.click());
      await settle();
    };
    act(() => sourceTab('branch').click());
    await settle();
    act(() => next().click());
    const main = current();
    await toggle();
    expect(current()).toBe(main);
    act(() => next().click());
    const filtered = current();
    await toggle();
    expect(current()).toBe(main);
    chooseBase('release');
    await settle();
    act(() => previous().click());
    const release = current();
    chooseBase('main');
    await settle();
    expect(current()).toBe(main);
    await toggle();
    expect(current()).toBe(filtered);
    await rerender({ open: false });
    await rerender({ open: true });
    expect(sourceTab('session').getAttribute('aria-pressed')).toBe('true');
    expect(current()).toBe(LONG_PATH);
    act(() => sourceTab('branch').click());
    await settle();
    expect(current()).toBe(main);
    chooseBase('release');
    await settle();
    expect(current()).toBe(release);
  });

  it('filters the loaded paths without changing selection, then cycles only matching files in display order', async () => {
    await renderPanel();
    expect(filter().getAttribute('aria-controls')).toBe(list().id);
    type('  FiLe-1 ');
    const hits = [1, 10, 11, 12].map((i) => FILES[i]!.path);
    expect(visible()).toEqual(hits);
    expect(current()).toBe(LONG_PATH);
    expect(list().hasAttribute('aria-activedescendant')).toBe(false);
    expect(container.querySelector('.review-path-total')?.textContent).toContain('4 of 14');
    expect(container.querySelector('.review-path-scope')?.textContent).toContain('Current file outside filter.');
    expect(container.querySelector('.review-path-scope')?.textContent).toContain('Find, Copy patch and Export patch include all 14 files.');
    act(() => previous().click());
    expect(current()).toBe(hits[3]);
    expect(list().getAttribute('aria-activedescendant')).toBe('review-file-12');
    act(() => next().click());
    expect(current()).toBe(hits[0]);
    pane().focus();
    expect(arrow(']')).toBe(true);
    expect(current()).toBe(hits[1]);
    expect(arrow('ArrowLeft')).toBe(true);
    expect(current()).toBe(hits[0]);
    list().focus();
    expect(arrow('End', list())).toBe(true);
    expect(current()).toBe(hits[3]);
    expect(arrow('ArrowDown', list())).toBe(true);
    expect(current()).toBe(hits[0]);
    expect(arrow('ArrowUp', list())).toBe(true);
    expect(current()).toBe(hits[3]);
    expect(arrow('Home', list())).toBe(true);
    expect(current()).toBe(hits[0]);
    act(() => action('Clear file filter').click());
    expect(document.activeElement).toBe(filter());
    expect(visible()).toHaveLength(FILES.length);
    expect(current()).toBe(hits[0]);
    expect(reviewChanges).toHaveBeenCalledTimes(1);
  });

  it('matches literal old and new names with Unicode normalization and native path separators', async () => {
    const moved: ReviewFile = {
      ...FILES[1]!, status: 'renamed', path: 'new/[item]+.ts', old_path: 'old/Café input.ts',
    };
    vi.mocked(reviewChanges).mockResolvedValue({ ...REVIEW, files: [FILES[0]!, moved] });
    await renderPanel();
    type('OLD\\Cafe\u0301 IN');
    expect(visible()).toEqual([moved.path]);
    expect(list().textContent).toContain('from old/Café input.ts');
    expect(current()).toBe(LONG_PATH);
    expect(arrow('Enter', filter())).toBe(true);
    expect(document.activeElement).toBe(pane());
    expect(current()).toBe(moved.path);
    expect(next().disabled).toBe(true);
    type('[item]+.');
    expect(visible()).toEqual([moved.path]);
    type('      ');
    expect(visible()).toHaveLength(2);
    expect(container.querySelector('.review-path-scope')).toBeNull();
    expect(reviewChanges).toHaveBeenCalledTimes(1);
  });

  it('keeps the active diff but removes hidden row actions and shortcuts when there are no matches', async () => {
    const prepare = vi.fn();
    await renderPanel({ prepareMention: prepare });
    type('nothing matches');
    expect(visible()).toEqual([]);
    expect(list().textContent).toContain('No matching files');
    expect(list().hasAttribute('aria-activedescendant')).toBe(false);
    expect(list().hasAttribute('aria-keyshortcuts')).toBe(false);
    expect(pane().hasAttribute('aria-keyshortcuts')).toBe(false);
    expect(previous().disabled && next().disabled).toBe(true);
    expect(arrow('Enter', filter())).toBe(true);
    expect(document.activeElement).toBe(filter());
    expect(arrow('Enter', list(), { shiftKey: true })).toBe(false);
    expect(prepare).not.toHaveBeenCalled();
    expect(current()).toBe(LONG_PATH);
    expect(arrow('Escape', filter())).toBe(true);
    expect(filter().value).toBe('');
    expect(visible()).toHaveLength(FILES.length);
    expect(arrow('Escape', filter())).toBe(true);
    expect(document.activeElement).toBe(list());
    expect(onClose).not.toHaveBeenCalled();
    expect(JSON.stringify(localStorage)).not.toContain('nothing matches');
  });

  it('keeps IME, input edit keys and reading keys separate from file navigation', async () => {
    await renderPanel();
    filter().focus();
    act(() => {
      // Native composition and input can arrive before a render.
      filter().dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(filter(), 'file-11.ts');
      filter().dispatchEvent(new InputEvent('input', { bubbles: true, isComposing: true }));
    });
    expect(arrow('Escape', filter())).toBe(false);
    expect(arrow('Enter', filter())).toBe(false);
    expect(arrow('ArrowDown', filter())).toBe(false);
    expect(current()).toBe(LONG_PATH);
    expect(visible()).toHaveLength(FILES.length);
    act(() => { filter().dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
    expect(visible()).toEqual([FILES[11]!.path]);
    expect(arrow('Enter', filter(), { isComposing: true })).toBe(false);
    expect(arrow('Enter', filter(), { keyCode: 229 })).toBe(false);
    expect(arrow('Enter', filter(), {}, true)).toBe(false);
    expect(arrow('Enter', filter(), { ctrlKey: true })).toBe(false);
    expect(arrow('Home', filter())).toBe(false);
    expect(arrow('ArrowLeft', filter())).toBe(false);
    expect(arrow('ArrowRight', filter())).toBe(false);
    expect(arrow('End', filter())).toBe(false);
    expect(current()).toBe(LONG_PATH);
    await rerender({ readingKeys: true });
    expect(arrow('ArrowDown', filter())).toBe(false);
    expect(current()).toBe(LONG_PATH);
    await rerender({ readingKeys: false });
    expect(arrow('ArrowDown', filter())).toBe(true);
    expect(document.activeElement).toBe(list());
    expect(current()).toBe(FILES[11]!.path);
    expect(onClose).not.toHaveBeenCalled();
  });

  it('does not lose a pending line comment to filtering, keyboard steps or row clicks', async () => {
    await renderPanel({ workspacePath: '/workspace' });
    act(() => container.querySelector<HTMLButtonElement>('[data-review-comment-button="new:2"]')!.click());
    const editor = container.querySelector<HTMLTextAreaElement>('.review-comment-input')!;
    type('Unsaved comment', editor);
    type('file-12');
    expect(previous().disabled && next().disabled).toBe(true);
    expect(arrow('Enter', filter())).toBe(true);
    expect(arrow('ArrowUp', filter())).toBe(true);
    act(() => list().querySelector<HTMLButtonElement>('.review-row')!.click());
    expect(current()).toBe(LONG_PATH);
    expect(editor.value).toBe('Unsaved comment');
    expect(editor.isConnected).toBe(true);
    pressEscape(filter());
    expect(filter().value).toBe('');
    expect(editor.isConnected).toBe(true);
    expect(onClose).not.toHaveBeenCalled();
  });

  it('keeps Find over all loaded code while typing and drops filters across owners, closes and sources', async () => {
    await renderPanel();
    act(() => action('Find in changes').click());
    const find = container.querySelector<HTMLInputElement>('.review-find-bar input')!;
    type('payload', find);
    const currentHit = pane().querySelector('[data-review-current]');
    expect(currentHit).not.toBeNull();
    type('legacy');
    expect(visible()).toEqual([FILES.at(-1)!.path]);
    expect(current()).toBe(LONG_PATH);
    expect(find.value).toBe('payload');
    expect(find.isConnected).toBe(true);
    expect(pane().querySelector('[data-review-current]')).toBe(currentHit);
    expect(document.activeElement).toBe(filter());
    await rerender({ refreshKey: 1 });
    expect(filter().value).toBe('legacy');
    await rerender({ workspacePath: '/project' });
    expect(filter().value).toBe('');
    type('nothing');
    await rerender({ open: false });
    await rerender({ open: true });
    expect(filter().value).toBe('');
    type('file');
    vi.mocked(reviewChanges).mockResolvedValue({ ...REVIEW, source: 'uncommitted', is_git: true });
    act(() => sourceTab('uncommitted').click());
    await settle();
    expect(filter().value).toBe('');
  });

  it('keeps line keys local to the active control and defers to selection, input, shortcuts and overlays', async () => {
    const keymap = effectiveKeymap({}, false);
    await renderPanel({ keymap });
    const button = pane().querySelector<HTMLButtonElement>('[data-review-comment-button]')!;
    expect(pane().getAttribute('aria-description')).toContain('Enter');
    expect(button.getAttribute('aria-description')).toContain('Page Up');
    pane().focus();
    expect(arrow('ArrowDown', button)).toBe(false);
    expect(arrow('c', button)).toBe(false);
    button.focus();
    for (const extra of [{ ctrlKey: true }, { altKey: true }, { metaKey: true }, { shiftKey: true },
      { keyCode: 229 }, { isComposing: true }]) {
      expect(arrow('ArrowDown', button, extra)).toBe(false);
      expect(arrow('c', button, extra)).toBe(false);
    }
    expect(arrow('c', button, {}, true)).toBe(false);
    expect(arrow('c', button, { repeat: true })).toBe(true);
    keymap.byChord.C = 'commandPalette';
    expect(arrow('c', button)).toBe(false);
    const dialog = document.createElement('div');
    dialog.setAttribute('aria-modal', 'true');
    container.append(dialog);
    expect(arrow('End', button)).toBe(false);
    dialog.remove();
    selectDiffLine(pane().querySelector('.diff-text')!);
    expect(arrow('PageDown', button)).toBe(false);
    expect(window.getSelection()?.isCollapsed).toBe(false);
    window.getSelection()?.removeAllRanges();
    await rerender({ readingKeys: true });
    expect(arrow('Home', button)).toBe(false);
    await rerender({ readingKeys: false });
    expect(current()).toBe(LONG_PATH);
    expect(container.querySelector('[data-review-composer]')).toBeNull();
    expect(reviewChanges).toHaveBeenCalledOnce();
    expect(onClose).not.toHaveBeenCalled();
  });

  it('clears the selection without closing Review when a diff menu returned focus to a line control', async () => {
    await renderPanel();
    const row = pane().querySelector<HTMLButtonElement>('[data-review-comment-button]')!;
    row.focus();
    selectDiffLine(pane().querySelector('.diff-text')!);
    expect(action('Quote selection').disabled).toBe(false);
    expect(arrow('Escape', row)).toBe(true);
    expect(window.getSelection()?.isCollapsed).toBe(true);
    expect(document.activeElement).toBe(row);
    expect(action('Quote selection').disabled).toBe(true);
    expect(onClose).not.toHaveBeenCalled();
    expect(arrow('Escape', row)).toBe(true);
    expect(onClose).toHaveBeenCalledOnce();
    expect(reviewChanges).toHaveBeenCalledOnce();
  });

  it('preserves live diff text during vertical navigation and clears it before leaving expanded Review', async () => {
    await renderPanel();
    act(() => expandButton().click());
    const diff = pane();
    diff.focus();
    const line = diff.querySelector('.diff-text')!;
    selectDiffLine(line);
    const selection = window.getSelection()!;
    const selected = selection.toString();
    expect(selected.length).toBeGreaterThan(0);
    for (const key of ['ArrowUp', 'ArrowDown', 'PageUp', 'PageDown', 'Home', 'End', 'Enter']) {
      expect(arrow(key)).toBe(false);
      expect(selection.toString()).toBe(selected);
      expect(current()).toBe(LONG_PATH);
      expect(document.activeElement).toBe(diff);
    }
    expect(arrow('Escape', diff, { isComposing: true })).toBe(false);
    expect(arrow('Escape', diff, { shiftKey: true })).toBe(false);
    expect(arrow('Escape', diff, { repeat: true })).toBe(true);
    expect(selection.toString()).toBe(selected);
    expect(action('Quote selection').disabled).toBe(false);
    const dialog = document.createElement('div');
    dialog.setAttribute('aria-modal', 'true');
    container.append(dialog);
    expect(arrow('Escape')).toBe(false);
    expect(selection.toString()).toBe(selected);
    dialog.remove();
    expect(arrow('Escape')).toBe(true);
    expect(selection.isCollapsed).toBe(true);
    expect(action('Quote selection').disabled).toBe(true);
    expect(document.activeElement).toBe(diff);
    expect(slot().classList.contains('is-expanded')).toBe(true);
    expect(arrow('Escape')).toBe(true);
    expect(slot().classList.contains('is-expanded')).toBe(false);
    expect(onClose).not.toHaveBeenCalled();
    expect(arrow('Escape')).toBe(true);
    expect(onClose).toHaveBeenCalledOnce();
    expect(reviewChanges).toHaveBeenCalledOnce();
    expect(onQuote).not.toHaveBeenCalled();
  });

  it('keeps explicit file movement and never borrows or clears a selection from another review', async () => {
    await renderPanel();
    pane().focus();
    selectDiffLine(pane().querySelector('.diff-text')!);
    expect(action('Quote selection').disabled).toBe(false);
    act(() => next().click());
    expect(current()).toBe(FILES[1].path);
    expect(action('Quote selection').disabled).toBe(true);
    const other = pane().cloneNode(true) as HTMLElement;
    container.append(other);
    pane().focus();
    selectDiffLine(other.querySelector('.diff-text')!);
    const selection = window.getSelection()!;
    const selected = selection.toString();
    expect(selected.length).toBeGreaterThan(0);
    expect(action('Quote selection').disabled).toBe(true);
    act(() => action('Collapse file').click());
    expect(selection.toString()).toBe(selected);
    expect(onQuote).not.toHaveBeenCalled();
    expect(reviewChanges).toHaveBeenCalledOnce();
  });

  it('wraps in displayed order, keeps focus and reveals a new diff from its start', async () => {
    await renderPanel();
    const diff = pane();
    diff.focus();
    diff.scrollTop = 80;
    expect(diff.getAttribute('aria-keyshortcuts')).toBe('ArrowLeft ArrowRight [ ]');
    expect(arrow('ArrowRight')).toBe(true);
    expect(current()).toBe(FILES[1]!.path);
    expect(document.activeElement).toBe(diff);
    expect(diff.scrollTop).toBe(0);
    expect(arrow('ArrowLeft')).toBe(true);
    expect(current()).toBe(LONG_PATH);
    expect(arrow('ArrowLeft')).toBe(true);
    expect(current()).toBe(FILES.at(-1)!.path);
    expect(arrow('ArrowRight')).toBe(true);
    expect(current()).toBe(LONG_PATH);
    diff.style.direction = 'rtl';
    expect(arrow('ArrowLeft')).toBe(true);
    expect(current()).toBe(FILES[1]!.path);
    expect(reviewChanges).toHaveBeenCalledTimes(1);
    expect(onQuote).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
  });

  const separated = () => reviewFile(LONG_PATH, 'modified', MODIFIED_DIFF +
    '@@ -41 +41 @@\n-previous\n+middle\n@@ -95 +95 @@\n-then\n+now\n', 3, 3);

  it('enters the explicitly displayed hunk and keeps its current line on reentry', async () => {
    vi.mocked(reviewChanges).mockResolvedValue(gitReview({ source: 'session', files: [separated(), FILES[1]] }));
    await renderPanel();
    pane().focus();
    expect(arrow(']', pane(), { shiftKey: true })).toBe(true);
    expect(arrow('Enter')).toBe(true);
    expect(document.activeElement?.getAttribute('data-review-comment-button')).toBe('old:41');
    expect(arrow('ArrowDown', document.activeElement as HTMLElement)).toBe(true);
    pane().focus();
    expect(arrow('Enter')).toBe(true);
    expect(document.activeElement?.getAttribute('data-review-comment-button')).toBe('new:41');
    expect(current()).toBe(LONG_PATH);
    expect(reviewChanges).toHaveBeenCalledOnce();
  });

  it('retargets Open after an explicit hunk step, guarding an earlier press even on a round trip', async () => {
    const open = vi.fn();
    vi.mocked(reviewChanges).mockResolvedValue(gitReview({ source: 'session', files: [separated(), FILES[1]] }));
    await renderPanel({ workspacePath: '/work', navigation: { workspace: '/work', open } });
    const button = container.querySelector<HTMLButtonElement>('.review-open-file')!;
    expect(button.title).toBe('Open ' + LONG_PATH + ' at line 2');
    const nextHunk = action('Next hunk');
    act(() => { button.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, button: 0 })); });
    act(() => nextHunk.click());
    expect(button.title).toBe('Open ' + LONG_PATH + ' at line 41');
    expect(button.getAttribute('aria-label')).toBe(button.title);
    act(() => action('Previous hunk').click());
    expect(button.title).toBe('Open ' + LONG_PATH + ' at line 2');
    act(() => button.click());
    expect(open).not.toHaveBeenCalled();
    pane().focus();
    expect(arrow('{', pane(), { shiftKey: true })).toBe(true);
    expect(button.title).toBe('Open ' + LONG_PATH + ' at line 95');
    act(() => button.click());
    expect(open).toHaveBeenCalledExactlyOnceWith({ kind: 'file', path: LONG_PATH, line: 95 }, button);
    expect(reviewChanges).toHaveBeenCalledOnce();
  });

  async function findSource(needle: string) {
    const open = vi.fn();
    const reviewWatch: NonNullable<ReviewPanelProps['reviewWatch']> = { current: null };
    vi.mocked(reviewChanges).mockResolvedValue(gitReview({ source: 'session', files: [separated()] }));
    await renderPanel({ workspacePath: '/work', reviewWatch, navigation: { workspace: '/work', open } });
    const body = pane();
    body.style.overflowY = 'auto';
    body.getBoundingClientRect = () => new DOMRect(10, 20, 520, 250);
    const heading = body.querySelector<HTMLElement>('.review-diff-head')!;
    Object.defineProperty(heading, 'offsetHeight', { value: 42 });
    Object.defineProperty(body, 'offsetHeight', { value: 250 });
    const button = body.querySelector<HTMLButtonElement>('.review-open-file')!;
    act(() => action('Find in changes').click());
    const input = slot().querySelector<HTMLInputElement>('.review-find-bar input')!;
    type(needle, input);
    function move(x = 120, y = 90, scroll = true) {
      const hit = body.querySelector<HTMLElement>('[data-review-current]')!;
      hit.getBoundingClientRect = () => new DOMRect(x, y, 32, 18);
      const lines = hit.closest<HTMLElement>('.diff-lines')!;
      lines.getBoundingClientRect = () => new DOMRect(10, 20, 520, 400);
      if (scroll) act(() => { lines.dispatchEvent(new Event('scroll')); });
    }
    move();
    return { button, open, move, input, reviewWatch };
  }

  it.each([
    ['iddle', '41, column 2'], ['previous', '2'], ['default', '3, column 8'],
  ])('tracks the visible Review Find start for %s through clipping, scrolling and dismissal', async (needle, label) => {
    const { button, open, move, input } = await findSource(needle);
    const prefix = 'Open ' + LONG_PATH + ' at line ';
    expect(button.title).toBe(prefix + label);
    expect(document.activeElement).toBe(input);
    for (const [x, y] of [[0, 90], [515, 30], [550, 80], [20, 312]]) {
      move(x, y);
      expect(button.title).toBe(prefix + '2');
      move();
      expect(button.ariaLabel).toBe(prefix + label);
    }
    // No scroll event has reached React yet. Recheck the viewport on click.
    move(0, 90, false);
    act(() => button.click());
    expect(open).toHaveBeenCalledExactlyOnceWith({ kind: 'file', path: LONG_PATH, line: 2 }, button);
    expect(arrow('Escape', input)).toBe(true);
    expect(button.title).toBe(prefix + '2');
    expect(reviewChanges).toHaveBeenCalledOnce();
  });

  it('keeps deliberate hunk navigation ahead of the last Review Find and a fresh step ahead of that hunk', async () => {
    const { button, open, input, move } = await findSource('now');
    const prefix = 'Open ' + LONG_PATH + ' at line ';
    expect(button.title).toBe(prefix + '95, column 1');
    expect(action('Next hunk').disabled).toBe(true);
    act(() => action('Next hunk').click());
    expect(button.title).toBe(prefix + '95, column 1');
    expect(arrow('Escape', input)).toBe(true);
    expect(action('Next hunk').disabled).toBe(false);
    act(() => action('Next hunk').click());
    expect(button.title).toBe(prefix + '41');
    act(() => button.click());
    expect(open).toHaveBeenCalledExactlyOnceWith({ kind: 'file', path: LONG_PATH, line: 41 }, button);
    act(() => action('Find in changes').click());
    const nextInput = slot().querySelector<HTMLInputElement>('.review-find-bar input')!;
    type('now', nextInput);
    move();
    expect(button.title).toBe(prefix + '95, column 1');
    expect(arrow('F3', nextInput)).toBe(true);
    move();
    expect(button.title).toBe(prefix + '95, column 1');
    expect(arrow('Escape', nextInput)).toBe(true);
    expect(button.title).toBe(prefix + '41');
    expect(reviewChanges).toHaveBeenCalledOnce();
  });

  it('retires a held Review Find activation on a new occurrence and a watched file change', async () => {
    const { button, open, input, move, reviewWatch } = await findSource('middle');
    const press = () => act(() => { button.dispatchEvent(new MouseEvent('mousedown', { bubbles: true })); });
    press();
    type('now', input);
    move();
    act(() => button.click());
    expect(open).not.toHaveBeenCalled();
    act(() => reviewWatch.current?.record({ paths: [{ path: 'other', kind: 'changed' }], truncated: false }));
    expect(button.title).toBe('Open ' + LONG_PATH + ' at line 95, column 1');
    press();
    act(() => reviewWatch.current?.record({ paths: [{ path: LONG_PATH, kind: 'changed' }], truncated: false }));
    expect(button.title).toBe('Open ' + LONG_PATH + ' at line 2');
    act(() => button.click());
    expect(open).not.toHaveBeenCalled();
    act(() => button.click());
    expect(open).toHaveBeenCalledExactlyOnceWith({ kind: 'file', path: LONG_PATH, line: 2 }, button);
  });

  it('forgets a manually chosen hunk on scroll away, file switch and refresh', async () => {
    const open = vi.fn();
    const files = [separated(), FILES[1]];
    vi.mocked(reviewChanges).mockResolvedValue(gitReview({ source: 'session', files }));
    await renderPanel({ workspacePath: '/work', navigation: { workspace: '/work', open } });
    const title = () => container.querySelector<HTMLButtonElement>('.review-open-file')?.title;
    const first = 'Open ' + LONG_PATH + ' at line 2';
    function choose() {
      act(() => action('Next hunk').click());
      expect(title()).toBe('Open ' + LONG_PATH + ' at line 41');
    }
    const body = pane();
    body.style.overflowY = 'auto';
    body.getBoundingClientRect = () => new DOMRect(0, 0, 520, 100);
    body.querySelectorAll<HTMLElement>('.diff-hunk-head').forEach((header, i) => {
      header.getBoundingClientRect = () => new DOMRect(0, 140 * i - body.scrollTop, 520, 20);
    });
    choose();
    expect(body.scrollTop).toBe(140);
    body.scrollTop = 0;
    act(() => { body.dispatchEvent(new Event('scroll')); });
    expect(title()).toBe(first);
    choose();
    act(() => next().click());
    expect(current()).toBe(FILES[1].path);
    act(() => previous().click());
    expect(title()).toBe(first);
    choose();
    await rerender({ refreshKey: 1 });
    expect(title()).toBe(first);
    expect(reviewChanges).toHaveBeenCalledTimes(2);
    expect(open).not.toHaveBeenCalled();
  });

  it('steps between displayed hunks at fractional zoom while preserving horizontal scroll, focus and reviewed marks', async () => {
    vi.mocked(reviewChanges).mockResolvedValue(gitReview({ source: 'session', files: [separated(), FILES[1]] }));
    await renderPanel({ workspacePath: '/work' });
    const body = pane();
    const mark = container.querySelector<HTMLInputElement>('[aria-label="Mark file reviewed"]')!;
    act(() => mark.click());
    const next = action('Next hunk');
    const previous = action('Previous hunk');
    expect(next.getAttribute('aria-keyshortcuts')).toBe('Shift+]');
    const count = () => body.querySelector('[data-review-hunks] [role="status"]')?.textContent;
    const headers = [...body.querySelectorAll<HTMLElement>('.diff-hunk-head')];
    const lines = body.querySelector<HTMLElement>('.diff-lines')!;
    body.style.overflowY = 'auto';
    body.getBoundingClientRect = () => new DOMRect(0, 20, 540, 150);
    Object.defineProperty(body, 'offsetWidth', { value: 360 });
    const title = body.querySelector<HTMLElement>('.review-diff-head')!;
    title.style.position = 'sticky';
    title.getBoundingClientRect = () => new DOMRect(0, 20, 540, 30);
    headers.forEach((header, i) => {
      header.getBoundingClientRect = () => new DOMRect(0, 50 + ([0, 160, 410][i] - body.scrollTop) * 1.5, 540, 20);
    });
    body.focus();
    lines.scrollLeft = 79;
    expect(count()).toBe('1/3');
    expect(arrow('}', body, { shiftKey: true })).toBe(true);
    expect(count()).toBe('2/3');
    expect(body.scrollTop).toBe(160);
    expect(body.querySelector('[data-review-hunk-current]')).toBe(headers[1]);
    expect(document.activeElement).toBe(body);
    expect(current()).toBe(LONG_PATH);
    act(() => next.click());
    expect(body.scrollTop).toBe(410);
    expect(arrow(']', body, { shiftKey: true })).toBe(true);
    expect(body.scrollTop).toBe(0);
    act(() => previous.click());
    expect(count()).toBe('3/3');
    body.scrollTop = 211;
    act(() => { body.dispatchEvent(new Event('scroll')); });
    expect(count()).toBe('2/3');
    expect(arrow('{', body, { shiftKey: true })).toBe(true);
    expect(body.scrollTop).toBe(0);
    expect(lines.scrollLeft).toBe(79);
    expect(mark.checked).toBe(true);
    expect(arrow(']')).toBe(true);
    expect(current()).toBe(FILES[1].path);
    expect(body.querySelector('[data-review-hunks], [data-review-hunk-current]')).toBeNull();
    expect(arrow('}', body, { shiftKey: true })).toBe(false);
    act(() => previous.click());
    expect(current()).toBe(FILES[1].path);
    expect(reviewChanges).toHaveBeenCalledTimes(1);
    expect(onQuote).not.toHaveBeenCalled();
  });

  it('leaves hunk navigation inactive during Find, comment editing, selection, composition and unrelated key chords', async () => {
    vi.mocked(reviewChanges).mockResolvedValue(gitReview({ source: 'session', files: [separated()] }));
    const keymap = effectiveKeymap({}, false);
    keymap.byChord['Shift+]'] = 'commandPalette';
    await renderPanel({ workspacePath: '/work', keymap });
    const body = pane();
    const next = action('Next hunk');
    const step = (extra = {}) => arrow('[', body, { shiftKey: true, ...extra });
    next.focus();
    expect(step()).toBe(false);
    expect(arrow('Enter', next)).toBe(false);
    body.focus();
    expect(arrow(']', body, { shiftKey: true, code: 'BracketRight' })).toBe(false);
    expect(arrow('}')).toBe(false);
    for (const extra of [{ altKey: true }, { metaKey: true }, { ctrlKey: true }, { repeat: true },
      { isComposing: true }, { keyCode: 229 }]) expect(step(extra)).toBe(false);
    expect(arrow('{', body, { shiftKey: true }, true)).toBe(false);
    const modal = document.createElement('dialog');
    modal.open = true;
    container.appendChild(modal);
    expect(step()).toBe(false);
    act(() => next.click());
    modal.remove();
    body.setAttribute('inert', '');
    expect(step()).toBe(false);
    body.removeAttribute('inert');
    const selection = document.getSelection()!;
    selection.selectAllChildren(body.querySelector('.diff-text')!);
    expect(step()).toBe(false);
    expect(next.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, cancelable: true }))).toBe(false);
    act(() => next.click());
    expect(selection.isCollapsed).toBe(false);
    selection.removeAllRanges();
    expect(next.parentElement?.textContent).toBe('1/3');
    act(() => next.click());
    expect(next.parentElement?.textContent).toBe('2/3');
    selectDiffLine(body.querySelector('.diff-text')!);
    expect(step()).toBe(false);
    selection.removeAllRanges();
    act(() => { document.dispatchEvent(new Event('selectionchange')); });
    expect(next.parentElement?.textContent).toBe('2/3');
    act(() => action('Find in changes').click());
    expect(next.disabled).toBe(true);
    body.focus();
    expect(step()).toBe(false);
    act(() => action('Find in changes').click());
    expect(next.parentElement?.textContent).toBe('2/3');
    act(() => body.querySelector<HTMLButtonElement>('[data-review-comment-button="new:2"]')!.click());
    expect(next.disabled).toBe(true);
    body.focus();
    expect(step()).toBe(false);
    expect(body.querySelector('[data-review-composer] textarea')).not.toBeNull();
    expect(reviewChanges).toHaveBeenCalledTimes(1);
    expect(onClose).not.toHaveBeenCalled();
  });

  it('changes even horizontally scrolled diffs using literal brackets in displayed order', async () => {
    await renderPanel();
    const diff = pane();
    diff.focus();
    diff.scrollTop = 90;
    diff.scrollLeft = 32;
    expect(arrow('ArrowRight')).toBe(false);
    expect(diff.scrollLeft).toBe(32);
    expect(arrow(']', diff, { code: 'BracketRight' })).toBe(true);
    expect(current()).toBe(FILES[1]!.path);
    expect(diff.scrollTop).toBe(0);
    expect(diff.scrollLeft).toBe(0);
    diff.style.direction = 'rtl';
    expect(arrow('[')).toBe(true);
    expect(current()).toBe(LONG_PATH);
    expect(arrow('[')).toBe(true);
    expect(current()).toBe(FILES.at(-1)!.path);
    expect(arrow(']')).toBe(true);
    expect(current()).toBe(LONG_PATH);
    expect(document.activeElement).toBe(diff);
    expect(reviewChanges).toHaveBeenCalledTimes(1);
    expect(onQuote).not.toHaveBeenCalled();
  });

  it('respects literal characters, held keys, IME, system chords and effective key bindings', async () => {
    const keymap = effectiveKeymap({}, false);
    await renderPanel({ keymap });
    const diff = pane();
    diff.focus();
    expect(arrow('ä', diff, { code: 'BracketLeft' })).toBe(false);
    for (const extra of [
      { shiftKey: true }, { ctrlKey: true }, { altKey: true }, { metaKey: true }, { repeat: true },
      { isComposing: true }, { keyCode: 229 },
    ]) expect(arrow(']', diff, extra)).toBe(false);
    expect(arrow('[', diff, {}, true)).toBe(false);
    for (const name of ['OS', 'Super', 'Hyper']) {
      const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: '[' });
      Object.defineProperty(event, 'getModifierState', { value: (mod: string) => mod === name });
      act(() => { diff.dispatchEvent(event); });
      expect(event.defaultPrevented).toBe(false);
    }
    // The global editor currently reserves bare printable keys. Exercise
    // the final effective binding check as well, including OS layout codes.
    keymap.byChord[']'] = 'commandPalette';
    expect(arrow(']', diff, { code: 'BracketRight' })).toBe(false);
    expect(current()).toBe(LONG_PATH);
    keymap.byChord['['] = 'findInSession';
    expect(arrow('[', diff, { code: 'BracketLeft' })).toBe(true);
    expect(current()).toBe(LONG_PATH);
    expect(container.querySelector('.review-find-bar input')).not.toBeNull();
  });

  it('keeps IME, modifiers, editing, selections, overlays and list controls in their original context', async () => {
    await renderPanel({ workspacePath: '/project' });
    const diff = pane();
    const list = container.querySelector<HTMLElement>('.review-groups')!;
    list.focus();
    expect(arrow('ArrowRight', list)).toBe(false);
    expect(arrow(']', list)).toBe(false);
    expect(arrow('[')).toBe(false);
    expect(arrow('ArrowRight', diff)).toBe(false);
    const control = action('Copy patch');
    control.focus();
    expect(arrow('ArrowLeft', control)).toBe(false);
    diff.focus();
    for (const extra of [
      { shiftKey: true }, { ctrlKey: true }, { altKey: true }, { metaKey: true }, { isComposing: true },
      { keyCode: 229 },
    ]) expect(arrow('ArrowLeft', diff, extra)).toBe(false);
    expect(arrow('ArrowLeft', diff, {}, true)).toBe(false);
    diff.addEventListener('keydown', (event) => event.preventDefault(), { once: true });
    expect(arrow('ArrowRight')).toBe(true);
    expect(current()).toBe(LONG_PATH);
    selectDiffLine(container.querySelector('.diff-text')!);
    expect(arrow('ArrowRight')).toBe(false);
    expect(arrow(']')).toBe(false);
    expect(window.getSelection()?.isCollapsed).toBe(false);
    window.getSelection()?.removeAllRanges();
    const dialog = document.createElement('div');
    dialog.setAttribute('aria-modal', 'true');
    container.append(dialog);
    expect(arrow('ArrowRight')).toBe(false);
    expect(arrow('[')).toBe(false);
    dialog.remove();
    act(() => action('Find in changes').click());
    expect(arrow('ArrowRight', container.querySelector('.review-find-bar input')!)).toBe(false);
    expect(arrow(']', container.querySelector('.review-find-bar input')!)).toBe(false);
    diff.focus();
    expect(arrow('ArrowRight')).toBe(false);
    act(() => action('Find in changes').click());
    act(() => container.querySelector<HTMLButtonElement>('[data-review-comment-button="new:2"]')!.click());
    const comment = container.querySelector<HTMLTextAreaElement>('[data-review-composer] textarea')!;
    expect(arrow('ArrowLeft', comment)).toBe(false);
    expect(arrow('[', comment)).toBe(false);
    diff.focus();
    expect(arrow('ArrowRight')).toBe(false);
    expect(arrow(']')).toBe(false);
    expect(comment.isConnected).toBe(true);
    expect(current()).toBe(LONG_PATH);
  });

  it('does not intercept horizontal scrolling, even at the edge of the hunk or pane', async () => {
    await renderPanel();
    const diff = pane();
    diff.focus();
    for (const element of [diff, ...diff.querySelectorAll<HTMLElement>('.diff-lines, .diff-hunk-head')]) {
      Object.defineProperty(element, 'clientWidth', { configurable: true, value: 300 });
      Object.defineProperty(element, 'scrollWidth', { configurable: true, value: 500 });
      element.scrollLeft = 200;
      expect(arrow('ArrowRight')).toBe(false);
      expect(arrow('ArrowLeft')).toBe(false);
      expect(current()).toBe(LONG_PATH);
      element.scrollLeft = 0;
      Object.defineProperty(element, 'scrollWidth', { configurable: true, value: 300 });
    }
    expect(arrow('ArrowRight')).toBe(true);
  });

  it('allows only a single rounding pixel at fractional zoom when the pane is at rest', async () => {
    await renderPanel();
    const diff = pane();
    diff.focus();
    const { dataset } = document.documentElement;
    const prior = dataset.zoom;
    try {
      Object.defineProperty(diff, 'clientWidth', { configurable: true, value: 519 });
      Object.defineProperty(diff, 'scrollWidth', { configurable: true, value: 520 });
      dataset.zoom = '100';
      expect(arrow('ArrowRight')).toBe(false);
      dataset.zoom = '120';
      diff.scrollLeft = 1;
      expect(arrow('ArrowRight')).toBe(false);
      diff.scrollLeft = 0;
      Object.defineProperty(diff, 'scrollWidth', { configurable: true, value: 521 });
      expect(arrow('ArrowLeft')).toBe(false);
      Object.defineProperty(diff, 'scrollWidth', { configurable: true, value: 520 });
      expect(arrow('ArrowRight')).toBe(true);
    } finally {
      if (prior === undefined) delete dataset.zoom;
      else dataset.zoom = prior;
    }
  });

  it('does not advertise or consume arrows for one file, ambiguous identities or reading mode', async () => {
    await renderPanel({ readingKeys: true });
    const blocked = () => {
      pane().focus();
      expect(pane().hasAttribute('aria-keyshortcuts')).toBe(false);
      expect(arrow('[')).toBe(false);
      expect(arrow(']')).toBe(false);
      expect(arrow('ArrowRight')).toBe(false);
      expect(arrow('ArrowLeft')).toBe(false);
    };
    blocked();
    expect(arrow('ArrowDown')).toBe(false);
    expect(arrow('End')).toBe(false);
    expect(current()).toBe(LONG_PATH);
    for (const [index, files] of [[FILES[0]!], [FILES[0]!, FILES[0]!]].entries()) {
      vi.mocked(reviewChanges).mockResolvedValue({ ...REVIEW, files });
      await rerender({ refreshKey: index + 1, readingKeys: false });
      blocked();
    }
  });
});

describe('ReviewPanel — contained drawer + Expand / Restore (T61)', () => {

  it('offers mentions only for existing Review paths and revokes a menu when the inventory refreshes', async () => {
    const insert = vi.fn();
    const prepare = vi.fn(() => ({ card: container, current: () => true, insert }));
    await renderPanel({ workspacePath: '/project', prepareMention: prepare });
    const list = container.querySelector<HTMLElement>('.review-groups')!;
    const first = container.querySelector<HTMLElement>('.review-row')!;
    const removed = container.querySelector<HTMLElement>('[data-review-path="src/legacy/removed.ts"]')!;
    const key = (node: HTMLElement, extra: KeyboardEventInit = {}) => {
      act(() => {
        node.focus();
        node.dispatchEvent(new KeyboardEvent('keydown', {
          key: 'Enter', shiftKey: true, bubbles: true, cancelable: true, ...extra,
        }));
      });
    };
    key(removed);
    key(list, { isComposing: true });
    key(list, { repeat: true });
    expect(prepare).not.toHaveBeenCalled();
    key(list);
    expect(prepare).toHaveBeenCalledWith('review', '/project', LONG_PATH);
    expect(insert).toHaveBeenCalledTimes(1);
    let stale: (() => void | Promise<void>) | undefined;
    act(() => {
      first.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
      stale = getContextMenuRequest()?.sections[0]?.items[0]?.onSelect;
      hideContextMenu();
    });
    expect(stale).toBeTypeOf('function');
    await rerender({ refreshKey: 2 });
    await act(async () => { stale!(); });
    expect(insert).toHaveBeenCalledTimes(1);
    expect(onQuote).not.toHaveBeenCalled();
  });

  it('renders long paths and a long diff line with every header action available', async () => {
    await renderPanel();
    expect(reviewChanges).toHaveBeenCalledWith('session', null, SESSION_ID);
    expect(container.querySelectorAll('.review-row')).toHaveLength(FILES.length);
    expect(container.querySelector('.review-groups')).toBeTruthy();
    expect(container.querySelector('.review-diff-pane')).toBeTruthy();

    const firstRow = container.querySelector<HTMLElement>('.review-row');
    expect(firstRow?.querySelector('.review-row-path')?.textContent).toBe(LONG_PATH);
    expect(firstRow?.getAttribute('title')).toBe(LONG_PATH);
    expect(container.querySelector('.review-diff-path')?.textContent).toBe(LONG_PATH);
    const addedText = Array.from(container.querySelectorAll('.review-diff .diff-text'));
    expect(addedText.some((node) => node.textContent === LONG_LINE)).toBe(true);

    // Quote, Refresh and Expand stay present in the toolbar; Close now lives
    // on the dock header (T72).
    expect(action('Quote selection')).toBeTruthy();
    expect(action('Refresh changes')).toBeTruthy();
    expect(slot().getAttribute('role')).toBe('tabpanel');
    expect(slot().getAttribute('aria-labelledby')).toBe('dock-tab-review');
    const expand = expandButton();
    expect(expand.getAttribute('aria-label')).toBe('Expand review');
    expect(expand.getAttribute('aria-pressed')).toBe('false');
    expect(slot().classList.contains('is-expanded')).toBe(false);
    expect(slot().getAttribute('data-review-expanded')).toBe('false');
  });

  it('Expand toggles the full-width state, Restore collapses it, and Esc exits expand before closing', async () => {
    await renderPanel();
    act(() => expandButton().click());
    expect(slot().classList.contains('is-expanded')).toBe(true);
    expect(slot().getAttribute('data-review-expanded')).toBe('true');
    expect(slot().hidden).toBe(false);
    expect(expandButton().getAttribute('aria-label')).toBe('Restore review');
    expect(expandButton().getAttribute('aria-pressed')).toBe('true');
    // The other toolbar actions are still there in the expanded state.
    expect(action('Quote selection')).toBeTruthy();
    expect(action('Refresh changes')).toBeTruthy();

    // Restore via the toggle returns to the contained dock width.
    act(() => expandButton().click());
    expect(slot().classList.contains('is-expanded')).toBe(false);
    expect(expandButton().getAttribute('aria-label')).toBe('Expand review');

    // Esc while inside the Review tab exits expand first and does not close.
    act(() => expandButton().click());
    expect(slot().classList.contains('is-expanded')).toBe(true);
    pressEscape(expandButton());
    expect(slot().classList.contains('is-expanded')).toBe(false);
    expect(slot().hidden).toBe(false);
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

  it('rechecks the selected diff before the toolbar can quote a stale range', async () => {
    await renderPanel();
    const first = container.querySelector('.review-diff .diff-text')!;
    selectDiffLine(first);
    const quote = action('Quote selection');
    expect(quote.disabled).toBe(false);
    // Simulate selection replacement before selectionchange reaches React.
    window.getSelection()!.removeAllRanges();
    act(() => quote.click());
    expect(onQuote).not.toHaveBeenCalled();
    expect(quote.disabled).toBe(true);
  });

  it('keeps T49 quote selection working after expanding the drawer', async () => {
    await renderPanel();
    const quote = action('Quote selection');
    expect(quote.disabled).toBe(true);

    const line = Array.from(container.querySelectorAll('.review-diff .diff-text')).find(
      (node) => node.textContent === LONG_LINE,
    );
    if (line == null) throw new Error('Missing diff text node');
    selectDiffLine(line);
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

  it('hands Expand / Restore to the dock through controlled expanded + onExpandedChange', async () => {
    const onExpandedChange = vi.fn();
    await renderPanel({ expanded: false, onExpandedChange });
    act(() => expandButton().click());
    expect(onExpandedChange).toHaveBeenLastCalledWith(true);
    // Controlled: the visual state follows the prop until the dock updates it.
    expect(expandButton().getAttribute('aria-pressed')).toBe('false');
    expect(slot().classList.contains('is-expanded')).toBe(false);

    await rerender({ expanded: true, onExpandedChange });
    expect(expandButton().getAttribute('aria-pressed')).toBe('true');
    expect(expandButton().getAttribute('aria-label')).toBe('Restore review');
    expect(slot().classList.contains('is-expanded')).toBe(true);

    // Esc inside the expanded tab restores first (reported to the dock), not close.
    pressEscape(expandButton());
    expect(onExpandedChange).toHaveBeenLastCalledWith(false);
    expect(onClose).not.toHaveBeenCalled();

    await rerender({ expanded: false, onExpandedChange });
    pressEscape(expandButton());
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});

// ---------------------------------------------------------------------------
// T68 — review sources: Session default + Uncommitted / Branch switching
// ---------------------------------------------------------------------------

const RENAMED_FILE: ReviewFile = {
  path: 'src/new-name.ts',
  status: 'renamed',
  old_path: 'src/old-name.ts',
  additions: 2,
  deletions: 1,
  diff: [
    'diff --git a/src/old-name.ts b/src/new-name.ts',
    'rename from src/old-name.ts',
    'rename to src/new-name.ts',
    '@@ -1,2 +1,3 @@',
    '-old',
    '+new',
    '+extra',
    '',
  ].join('\n'),
  binary: false,
  truncated: false,
};

const EMPTY_TOTALS = { files: 0, additions: 0, deletions: 0, truncated: false };

function gitReview(overrides: Partial<SessionReview> = {}): SessionReview {
  const files = overrides.files ?? [FILES[0], RENAMED_FILE];
  return {
    ...REVIEW,
    baseline: null,
    source: 'uncommitted',
    base: null,
    label: 'Working tree',
    current_branch: 'feature',
    bases: ['main', 'release'],
    is_git: true,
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

function sourceTab(source: 'session' | 'uncommitted' | 'branch' | 'committed' | 'turn'): HTMLButtonElement {
  const node = container.querySelector<HTMLButtonElement>(`[data-review-source="${source}"]`);
  if (node === null) throw new Error(`Missing review source tab ${source}`);
  return node;
}

function baseSelect(): HTMLSelectElement {
  const node = container.querySelector<HTMLSelectElement>('[data-testid="review-base-select"]');
  if (node === null) throw new Error('Missing review base select');
  return node;
}

function chooseBase(value: string): void {
  act(() => {
    const select = baseSelect();
    select.value = value;
    select.dispatchEvent(new Event('change', { bubbles: true }));
  });
}

function clickRetry(): void {
  const retry = Array.from(container.querySelectorAll('button')).find(
    (button) => button.textContent === 'Retry',
  );
  if (retry === undefined) throw new Error('Missing Retry button');
  act(() => retry.click());
}

describe('ReviewPanel — last turn', () => {
  const workspace = '/work/app';
  function data(suffix = 'latest', files = ['one.txt', 'two.txt']) {
    const turn = userMessage('aaaa0000-1111-4111-8111-111111111111', 'update');
    const message_id = 'bbbb0000-1111-4111-8111-111111111111';
    const result_id = 'cccc0000-1111-4111-8111-111111111111';
    const call_id = 'operation';
    const name = 'apply_patch';
    const diff = files.map(file =>
      '--- a/' + file + '\n+++ b/' + file + '\n@@ -1 +1 @@\n-old\n+' + file + ' ' + suffix + '\n').join('');
    return stateFromSnapshot(snapshot({ messages: [
      turn, assistantMessage(message_id, [toolCallPart(call_id, name, { path: 'ignore.txt' })]),
      { ...toolMessage(result_id, [toolResultPart(call_id, name, 'do not display')]),
        tool_changes: [{ name, call_id, message_id, result_id, diff }] },
    ] })).turns;
  }
  const last = () => container.querySelector('.review-turn');
  const check = () => container.querySelector<HTMLInputElement>('[aria-label="Mark file reviewed"]')!;

  beforeEach(async () => {
    vi.stubGlobal('__TAURI_INTERNALS__', {});
    await renderPanel({ lastTurns: data(), workspacePath: workspace, sessionCreatedAt: 17,
      commentProject: { workspace, owner: {}, current: () => true } });
    act(() => sourceTab('turn').click());
    await settle();
  });
  afterEach(() => { vi.unstubAllGlobals(); });

  it('updates the Last turn width shortcut and removes stale hints after unbinding', async () => {
    const button = () => last()!.querySelector<HTMLButtonElement>('.review-expand-action')!;
    expect(button().getAttribute('aria-keyshortcuts')).toBeNull();
    await rerender({ keymap: effectiveKeymap({ expandReview: ['F8', 'F9'] }, true) });
    expect(button().title).toBe('Expand review (F8)');
    expect(button().getAttribute('aria-keyshortcuts')).toBe('F8 F9');
    act(() => button().click());
    expect(button().title).toBe('Restore review (F8)');
    await rerender({ keymap: effectiveKeymap({ expandReview: [] }, true) });
    expect(button().title).toBe('Restore review');
    expect(button().getAttribute('aria-keyshortcuts')).toBeNull();
  });

  const findInput = () => container.querySelector<HTMLInputElement>('.review-turn .review-find-bar .find-input');
  const savedBody = () => container.querySelector<HTMLElement>('.review-turn-body')!;
  function key(target: HTMLElement, key: string, modifiers?: KeyboardEventInit) {
    const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...modifiers });
    act(() => { target.dispatchEvent(event); });
    return event.defaultPrevented;
  }
  function search(value: string) {
    const input = findInput()!;
    act(() => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, value);
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });
    return input;
  }

  it('shares wrapping between saved and live changes, keeping the exact selection, Find and page', async () => {
    const wrap = () => action('Wrap diff lines');
    const body = () => savedBody().querySelector<HTMLElement>('[data-review-wrap]')!;
    const line = savedBody().querySelector('.diff-line-add .diff-text')!;
    expect(body().dataset.reviewWrap).toBe('false');
    selectDiffLine(line);
    const event = new MouseEvent('mousedown', { button: 0, bubbles: true, cancelable: true });
    act(() => { wrap().dispatchEvent(event); });
    expect(event.defaultPrevented).toBe(true);
    act(() => wrap().click());
    expect(body().dataset.reviewWrap).toBe('true');
    expect(localStorage.getItem(REVIEW_WRAP_KEY)).toBe('wrap');
    expect(savedBody().querySelector('.diff-line-add .diff-text')).toBe(line);
    expect(document.getSelection()?.toString()).toBe('one.txt latest');
    document.getSelection()?.removeAllRanges();
    act(() => action('Find in changes').click());
    const input = search('latest');
    key(input, 'Enter');
    const hit = body().querySelector('[data-review-current]')!;
    expect(hit.closest('.diff-text')?.textContent).toBe('two.txt latest');
    act(() => wrap().click());
    expect(body().dataset.reviewWrap).toBe('false');
    expect(body().querySelector('[data-review-current]')).toBe(hit);
    expect(document.activeElement).toBe(input);
    expect(input.value).toBe('latest');
    expect(reviewChanges).toHaveBeenCalledTimes(1);
    expect(onQuote).not.toHaveBeenCalled();
    act(() => wrap().click());
    act(() => sourceTab('session').click());
    await settle();
    expect(wrap().getAttribute('aria-pressed')).toBe('true');
    act(() => wrap().click());
    act(() => sourceTab('turn').click());
    await settle();
    expect(body().dataset.reviewWrap).toBe('false');
    expect(reviewChanges).toHaveBeenCalledTimes(2);
    localStorage.removeItem(REVIEW_WRAP_KEY);
  });

  it('keeps a visible historical line in place without focusing or scrolling outside the diff', () => {
    const pane = savedBody();
    const line = pane.querySelector<HTMLElement>('.diff-line-add')!;
    const previous = Object.getOwnPropertyDescriptor(document, 'elementFromPoint');
    const viewport = new DOMRect(0, 12, 290, 190);
    pane.style.overflowY = 'auto'; // The Last turn body owns its scrollbar in workbench.css.
    pane.getBoundingClientRect = () => viewport;
    Object.defineProperty(pane, 'offsetHeight', { value: 190 });
    pane.scrollTop = 80;
    line.getBoundingClientRect = () => new DOMRect(0,
      105 - pane.scrollTop + (line.closest('[data-review-wrap=true]') ? 245 : 0), 230, 18);
    Object.defineProperty(document, 'elementFromPoint', { configurable: true, value: () => line });
    try {
      pane.focus();
      act(() => action('Wrap diff lines').click());
      expect(pane.scrollTop).toBe(325);
      expect(last()?.scrollTop).toBe(0);
      expect(document.activeElement).toBe(pane);
      act(() => action('Wrap diff lines').click());
      expect(pane.scrollTop).toBe(80);
      expect(reviewChanges).toHaveBeenCalledTimes(1);
    } finally {
      localStorage.removeItem(REVIEW_WRAP_KEY);
      if (previous) Object.defineProperty(document, 'elementFromPoint', previous);
      else Reflect.deleteProperty(document, 'elementFromPoint');
    }
  });

  it('cycles focused recorded files in picker order, preserving marks, focus and scrolling wide code', async () => {
    await rerender({ lastTurns: data('latest', ['1.txt', '2.txt', '3.txt']) });
    act(() => check().click());
    const body = savedBody();
    body.focus();
    expect(body.getAttribute('aria-keyshortcuts')).toBe('ArrowLeft ArrowRight [ ]');
    expect(key(body, '[')).toBe(true);
    expect(body.textContent).toContain('3.txt latest');
    expect(check().checked).toBe(false);
    expect(key(body, 'ArrowRight')).toBe(true);
    expect(body.textContent).toContain('1.txt latest');
    expect(check().checked).toBe(true);
    body.style.direction = 'rtl';
    expect(key(body, 'ArrowLeft')).toBe(true);
    expect(body.textContent).toContain('2.txt latest');
    body.scrollLeft = -30;
    body.scrollTop = 45;
    expect(key(body, 'ArrowLeft')).toBe(false);
    expect(body.scrollLeft).toBe(-30);
    expect(key(body, ']')).toBe(true);
    expect(body.scrollLeft).toBe(0);
    expect(body.scrollTop).toBe(0);
    expect(body.textContent).toContain('3.txt latest');
    expect(document.activeElement).toBe(body);
    expect(reviewChanges).toHaveBeenCalledTimes(1);
    expect(onQuote).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
  });

  it('steps between recorded hunks rather than pages inside a large saved hunk', async () => {
    const suffix = 'latest\n@@ -10,405 +10,405 @@\n-earlier\n+later\n' +
      ' context\n'.repeat(404) + '@@ -500 +500 @@\n-before\n+last';
    await rerender({ lastTurns: data(suffix, ['one.txt']) });
    const body = savedBody();
    const pages = container.querySelector<HTMLSelectElement>('[aria-label="Last turn hunk page"]')!;
    expect(pages.options).toHaveLength(4);
    act(() => check().click());
    body.focus();
    body.querySelector<HTMLElement>('.diff-lines')!.scrollLeft = 31;
    expect(key(body, '}', { shiftKey: true })).toBe(true);
    expect(pages.selectedIndex).toBe(1);
    expect(body.querySelector<HTMLElement>('.diff-lines')!.scrollLeft).toBe(31);
    expect(document.activeElement).toBe(body);
    act(() => action('Next hunk').click());
    expect(pages.selectedIndex).toBe(3);
    expect(body.textContent).toContain('last');
    act(() => action('Previous hunk page').click());
    expect(pages.selectedIndex).toBe(2);
    expect(action('Next hunk').parentElement?.textContent).toBe('2/3');
    expect(key(body, '[', { shiftKey: true })).toBe(true);
    expect(pages.selectedIndex).toBe(0);
    expect(check().checked).toBe(true);
    expect(key(body, 'f', { ctrlKey: true })).toBe(true);
    const input = search('last');
    expect(pages.selectedIndex).toBe(3);
    expect(action('Next hunk').disabled).toBe(true);
    body.focus();
    expect(key(body, '}', { shiftKey: true })).toBe(false);
    expect(findInput()).toBe(input);
    expect(pages.selectedIndex).toBe(3);
    expect(reviewChanges).toHaveBeenCalledTimes(1);
  });

  it('reserves saved diff browsing for uncovered, unselected, unmodified, focused code only', async () => {
    const keymap = effectiveKeymap({}, false);
    keymap.byChord[']'] = 'commandPalette';
    await rerender({ keymap });
    const body = savedBody();
    const picker = container.querySelector<HTMLSelectElement>('[aria-label="Last turn file"]')!;
    picker.focus();
    expect(key(body, '[')).toBe(false);
    expect(key(picker, 'ArrowLeft')).toBe(false);
    body.focus();
    expect(key(body, ']', { code: 'BracketRight' })).toBe(false);
    for (const modifiers of [{ repeat: true }, { isComposing: true }, { keyCode: 229 }, { metaKey: true },
      { altKey: true }, { ctrlKey: true }, { shiftKey: true }]) expect(key(body, '[', modifiers)).toBe(false);
    body.setAttribute('aria-hidden', 'true');
    expect(key(body, 'ArrowRight')).toBe(false);
    body.removeAttribute('aria-hidden');
    const selection = document.getSelection()!;
    selection.selectAllChildren(body.querySelector('.diff-text')!);
    expect(key(body, '[')).toBe(false);
    selection.removeAllRanges();
    const lines = body.querySelector('.diff-lines')!;
    Object.defineProperty(lines, 'scrollWidth', { value: 600 });
    expect(key(body, 'ArrowRight')).toBe(false);
    expect(body.textContent).toContain('one.txt latest');
    expect(key(body, '[')).toBe(true);
    expect(body.textContent).toContain('two.txt latest');
    expect(key(body, 'f', { ctrlKey: true })).toBe(true);
    const input = search('one.txt');
    body.focus();
    expect(key(body, '[')).toBe(false);
    expect(findInput()).toBe(input);
    expect(body.textContent).toContain('one.txt latest');
    expect(body.hasAttribute('aria-keyshortcuts')).toBe(false);
    expect(reviewChanges).toHaveBeenCalledTimes(1);
  });

  it('does not cycle with a single file, a paused keymap, a retired edit or stale focus', async () => {
    await rerender({ lastTurns: data('saved', ['only.txt']) });
    savedBody().focus();
    expect(key(savedBody(), ']')).toBe(false);
    expect(savedBody().hasAttribute('aria-keyshortcuts')).toBe(false);
    const turns = data();
    await rerender({ lastTurns: turns, readingKeys: true });
    savedBody().focus();
    expect(key(savedBody(), ']')).toBe(false);
    await rerender({ readingKeys: false });
    const body = savedBody();
    body.focus();
    turns[0].tools[0].changeChecked = undefined;
    expect(key(body, ']')).toBe(false);
    await rerender({ lastTurns: undefined });
    expect(body.isConnected).toBe(false);
    expect(key(body, 'ArrowRight')).toBe(false);
    expect(last()?.textContent).not.toContain('two.txt');
    expect(reviewChanges).toHaveBeenCalledTimes(1);
  });

  it.each([false, true])('handles local Find and Escape before the transcript on Mac=%s', async (mac) => {
    await rerender({ keymap: effectiveKeymap({}, mac) });
    const mod = mac ? { metaKey: true } : { ctrlKey: true };
    act(() => check().click());
    savedBody().focus();
    expect(key(savedBody(), 'f', { ...mod, isComposing: true })).toBe(false);
    expect(findInput()).toBeNull();
    expect(key(savedBody(), 'f', mod)).toBe(true);
    expect(document.activeElement).toBe(findInput());
    const input = search('LATEST');
    const text = () => savedBody().querySelector('[data-review-current]')?.closest('.diff-text');
    expect(text()?.textContent).toBe('one.txt latest');
    expect(key(input, 'Enter', { isComposing: true })).toBe(false);
    expect(text()?.textContent).toBe('one.txt latest');
    expect(key(input, 'Enter')).toBe(true);
    expect(text()?.textContent).toBe('two.txt latest');
    expect(check().checked).toBe(false);
    expect(key(input, 'g', { ...mod, shiftKey: true })).toBe(true);
    expect(text()?.textContent).toBe('one.txt latest');
    expect(check().checked).toBe(true);
    expect(key(input, 'F3')).toBe(true);
    expect(text()?.textContent).toBe('two.txt latest');
    selectDiffLine(text()!);
    expect(window.getSelection()?.toString()).toBe('two.txt latest');
    expect(container.querySelector('[data-testid="review-quote-action"]')).toBeNull();
    expect(key(input, 'Escape', { repeat: true })).toBe(true);
    expect(findInput()).toBe(input);
    expect(key(input, 'Escape')).toBe(true);
    expect(findInput()).toBeNull();
    expect(document.activeElement).toBe(savedBody());
    expect(savedBody().textContent).toContain('two.txt latest');
    expect(onClose).not.toHaveBeenCalled();
    expect(onQuote).not.toHaveBeenCalled();
    expect(reviewChanges).toHaveBeenCalledTimes(1);
  });

  it('retires Find for manual navigation, replacement, hidden edits and changed sessions', async () => {
    const open = () => act(() => action('Find in changes').click());
    open();
    search('do not display');
    expect(last()?.querySelector('.find-status')?.textContent).toContain('No matches');
    search('latest');
    act(() => action('Next file').click());
    expect(savedBody().textContent).toContain('two.txt latest');
    expect(findInput()).toBeNull();
    open();
    const stale = search('latest');
    await rerender({ lastTurns: data('updated') });
    expect(findInput()).toBeNull();
    expect(stale.isConnected).toBe(false);
    expect(savedBody().textContent).toContain('one.txt updated');
    open();
    expect(findInput()?.value).toBe('');
    search('updated');
    await rerender({ lastTurns: undefined });
    expect(findInput()).toBeNull();
    expect(last()?.querySelector('[data-review-current]')).toBeNull();
    expect(action('Find in changes').disabled).toBe(true);
    await rerender({ lastTurns: data() });
    open();
    search('latest');
    await rerender({ sessionId: '44444444-1111-4111-8111-111111111111' });
    expect(findInput()).toBeNull();
    expect(last()?.textContent).not.toContain('latest');
    expect(reviewChanges).toHaveBeenCalledTimes(1);
  });

  it('honors the effective keyboard binding, covered controls and an in-place retired operation', async () => {
    const bindings = effectiveKeymap({}, false);
    bindings.byChord['['] = 'findInSession';
    const turns = data();
    await rerender({ lastTurns: turns, keymap: bindings });
    savedBody().focus();
    const popup = document.createElement('dialog');
    popup.setAttribute('open', '');
    container.append(popup);
    expect(key(savedBody(), '[', { code: 'BracketLeft' })).toBe(false);
    expect(findInput()).toBeNull();
    popup.remove();
    expect(key(savedBody(), '[', { code: 'BracketLeft' })).toBe(true);
    const input = search('latest');
    expect(last()?.querySelector('.review-find-match')).not.toBeNull();
    turns[0].tools[0].changeChecked = undefined;
    search('old');
    expect(input.isConnected).toBe(false);
    expect(last()?.querySelector('.review-turn-body')).toBeNull();
    expect(action('Find in changes').disabled).toBe(true);
    expect(reviewChanges).toHaveBeenCalledTimes(1);
  });

  it('shows only the selected approved operation and returns directly to a chosen live source', async () => {
    expect(last()?.textContent).toContain('one.txt latest');
    expect(last()?.textContent).not.toContain('two.txt latest');
    expect(last()?.textContent).not.toContain('ignore.txt');
    expect(last()?.textContent).not.toContain('do not display');
    expect(last()?.querySelector('[data-review-diff], [data-review-comment-ui], [data-testid="review-quote-action"]')).toBeNull();
    act(() => check().click());
    act(() => action('Next file').click());
    expect(check().checked).toBe(false);
    expect(last()?.textContent).toContain('two.txt latest');
    expect(last()?.textContent).toContain('1 of 2 reviewed');
    act(() => action('Previous file').click());
    expect(check().checked).toBe(true);
    expect(reviewChanges).toHaveBeenCalledTimes(1);
    act(() => sourceTab('uncommitted').click());
    await settle();
    expect(reviewChanges).toHaveBeenCalledTimes(2);
    expect(reviewChanges).toHaveBeenLastCalledWith('uncommitted', null, SESSION_ID, false, undefined, workspace);
    expect(last()).toBeNull();
    expect(document.activeElement).toBe(sourceTab('uncommitted'));
  });

  it('preserves known Git source restrictions across a visit to Last turn', async () => {
    vi.mocked(reviewChanges).mockResolvedValue({ ...REVIEW, is_git: false });
    act(() => sourceTab('session').click());
    await settle();
    expect(sourceTab('uncommitted').disabled).toBe(true);
    act(() => sourceTab('turn').click());
    await settle();
    expect(sourceTab('branch').disabled).toBe(true);
    expect(sourceTab('uncommitted').disabled).toBe(true);
    expect(last()?.textContent).toContain('one.txt latest');
    expect(reviewChanges).toHaveBeenCalledTimes(2);
  });

  it('retires marks and content on replacement, hidden edits and switched owners without a workspace read', async () => {
    act(() => check().click());
    await rerender({ lastTurns: data('replacement'), refreshKey: 2 });
    expect(last()?.textContent).toContain('one.txt replacement');
    expect(last()?.textContent).not.toContain('one.txt latest');
    expect(check().checked).toBe(false);
    act(() => check().click());
    await rerender({ lastTurns: undefined });
    expect(last()?.querySelector('.diff-view')).toBeNull();
    expect(sourceTab('turn').disabled).toBe(true);
    await rerender({ lastTurns: data() });
    expect(check().checked).toBe(false);
    await rerender({ sessionId: '44444444-1111-4111-8111-111111111111' });
    expect(last()?.querySelector('.diff-view')).toBeNull();
    expect(reviewChanges).toHaveBeenCalledTimes(1);
    expect(readReviewImage).not.toHaveBeenCalled();
  });
});

describe('ReviewPanel — review sources (T68)', () => {
  it('loads committed changes on a separate receipt with base, filter, marks and no working-file actions', async () => {
    const file = { ...FILES[0], diff: 'index abc..def 100644\n' + MODIFIED_DIFF };
    const files = [file, FILES[1]];
    const workspace = '/work/app';
    vi.mocked(reviewChanges).mockImplementation(async (source = 'session', base = null, _session, whitespace = false) =>
      gitReview({ source, files, base: source === 'committed' || source === 'branch' ? base ?? 'main' : null,
        ignore_whitespace: whitespace, review_ticket: SESSION_ID }));
    vi.stubGlobal('__TAURI_INTERNALS__', {});
    try {
      await renderPanel({ workspacePath: workspace, sessionCreatedAt: 17, prepareMention: vi.fn(),
        navigation: { workspace, open: vi.fn() } });
      const mark = () => container.querySelector<HTMLInputElement>('[aria-label="Mark file reviewed"]')!;
      act(() => sourceTab('committed').click());
      await settle();
      expect(reviewChanges).toHaveBeenLastCalledWith('committed', null, SESSION_ID, false, undefined, workspace);
      expect(baseSelect().value).toBe('main');
      expect(container.querySelector('.review-open-file, .review-context, .review-image')).toBeNull();
      expect(container.querySelector('.review-groups')?.getAttribute('aria-keyshortcuts')).toBeNull();
      act(() => mark().click());
      expect(mark().checked).toBe(true);
      expect(mark().getAttribute('aria-description')).toBe('1 of 2 files reviewed');
      expect(container.querySelector('[data-review-checked]')?.getAttribute('data-review-path')).toBe(file.path);
      chooseBase('release');
      await settle();
      expect(reviewChanges).toHaveBeenLastCalledWith('committed', 'release', SESSION_ID, false, undefined, workspace);
      expect(mark().checked).toBe(false);
      act(() => mark().click());
      await rerender({ refreshKey: 1 });
      expect(mark().checked).toBe(false);
      act(() => container.querySelector<HTMLInputElement>('[data-testid="review-ignore-whitespace"]')!.click());
      await settle();
      expect(reviewChanges).toHaveBeenLastCalledWith('committed', 'release', SESSION_ID, true, undefined, workspace);
      act(() => mark().click());
      act(() => sourceTab('branch').click());
      await settle();
      expect(reviewChanges).toHaveBeenLastCalledWith('branch', 'release', SESSION_ID, true, undefined, workspace);
      expect(mark().checked).toBe(false);
      expect(container.querySelector('.review-open-file')).not.toBeNull();
      expect(readReviewImage).not.toHaveBeenCalled();
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it('blocks missing bases and refuses a working tree fallback for committed results', async () => {
    vi.mocked(reviewChanges).mockResolvedValue(gitReview({ source: 'session', bases: [] }));
    await renderPanel();
    expect(sourceTab('committed').disabled).toBe(true);
    vi.mocked(reviewChanges).mockResolvedValue(gitReview({ source: 'branch', base: 'main' }));
    await rerender({ refreshKey: 2 });
    act(() => sourceTab('committed').click());
    await settle();
    expect(container.textContent).toContain('Cannot compare committed changes.');
    expect(container.querySelector('[role="alert"]')?.textContent)
      .toBe('Cannot compare committed changes. Open the repository root and choose an available base branch.');
    expect(container.querySelector('.review-state-detail')).toBeNull();
    expect(container.querySelector('.review-diff-pane, .review-mark-file, .review-open-file')).toBeNull();
  });

  it('offers explicit current image loading only for a live working tree review and ignores synthetic clicks', async () => {
    const workspace = '/work/app';
    vi.stubGlobal('__TAURI_INTERNALS__', {});
    try {
      vi.mocked(reviewChanges).mockImplementation(async (source = 'session', _base, _id, whitespace = false) =>
        gitReview({
          source, review_ticket: '22222222-2222-4222-8222-222222222222', ignore_whitespace: whitespace,
          files: [{ ...reviewFile('asset.png', 'added', '', 0, 0), binary: true }],
        }));
      await renderPanel({
        workspacePath: workspace, sessionCreatedAt: 17,
        commentProject: { workspace, owner: {}, current: () => true }, imageCurrent: () => true,
      });
      const button = () => container.querySelector<HTMLButtonElement>('.review-image button');
      expect(button()).toBeNull();
      act(() => sourceTab('uncommitted').click());
      await settle();
      expect(button()?.textContent).toBe('Load current image');
      act(() => button()!.click());
      await settle();
      expect(readReviewImage).not.toHaveBeenCalled();
      await rerender({ imageCurrent: undefined });
      expect(button()).toBeNull();
      expect(container.textContent).toContain('Current image preview unavailable');
      await rerender({ imageCurrent: () => true });
      expect(button()?.textContent).toBe('Load current image');
      act(() => container.querySelector<HTMLInputElement>('[data-testid="review-ignore-whitespace"]')!.click());
      await settle();
      expect(button()).toBeNull();
      expect(readReviewImage).not.toHaveBeenCalled();
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it('defaults to Session, switches to Uncommitted and Branch, and refreshes the selected source', async () => {
    vi.mocked(reviewChanges).mockImplementation((source = 'session', base = null) => {
      if (source === 'uncommitted') return Promise.resolve(gitReview());
      if (source === 'branch') {
        const resolved = base ?? 'main';
        return Promise.resolve(
          gitReview({
            source: 'branch',
            base: resolved,
            label: `vs ${resolved}`,
            files: [FILES[0]],
          }),
        );
      }
      return Promise.resolve(REVIEW);
    });
    await renderPanel();

    // Default: Session source, all options enabled (legacy payload metadata).
    expect(reviewChanges).toHaveBeenLastCalledWith('session', null, SESSION_ID);
    expect(sourceTab('session').getAttribute('aria-pressed')).toBe('true');
    expect(sourceTab('uncommitted').disabled).toBe(false);
    expect(sourceTab('branch').disabled).toBe(false);
    expect(container.querySelector('[data-testid="review-base-select"]')).toBeNull();

    // Uncommitted: git review, rename group/mark/old→new header.
    act(() => sourceTab('uncommitted').click());
    await settle();
    expect(reviewChanges).toHaveBeenLastCalledWith('uncommitted', null, SESSION_ID);
    expect(sourceTab('uncommitted').getAttribute('aria-pressed')).toBe('true');
    expect(sourceTab('session').getAttribute('aria-pressed')).toBe('false');
    const renamedRow = container.querySelector<HTMLElement>(
      '.review-row[data-review-path="src/new-name.ts"]',
    );
    if (renamedRow === null) throw new Error('Missing renamed row');
    expect(renamedRow.querySelector('.review-mark')?.textContent).toBe('R');
    expect(renamedRow.getAttribute('title')).toBe('src/old-name.ts → src/new-name.ts');
    const groupTitles = Array.from(container.querySelectorAll('.review-group-title')).map(
      (node) => node.textContent,
    );
    expect(groupTitles).toEqual(['Modified', 'Renamed']);
    act(() => renamedRow.click());
    await settle();
    expect(container.querySelector('.review-diff-path')?.textContent).toBe(
      'src/old-name.ts → src/new-name.ts',
    );
    expect(container.querySelector('[data-testid="review-base-select"]')).toBeNull();

    // Refresh refetches the selected source (Uncommitted), not Session.
    const callsBeforeRefresh = vi.mocked(reviewChanges).mock.calls.length;
    act(() => action('Refresh changes').click());
    await settle();
    expect(vi.mocked(reviewChanges).mock.calls.length).toBe(callsBeforeRefresh + 1);
    expect(reviewChanges).toHaveBeenLastCalledWith('uncommitted', null, SESSION_ID);

    // Branch: auto base shown in the picker; totals update.
    act(() => sourceTab('branch').click());
    await settle();
    expect(reviewChanges).toHaveBeenLastCalledWith('branch', null, SESSION_ID);
    expect(sourceTab('branch').getAttribute('aria-pressed')).toBe('true');
    expect(baseSelect().value).toBe('main');
    expect(Array.from(baseSelect().options).map((option) => option.value)).toEqual(['main', 'release']);
    expect(container.querySelector('.review-summary')?.textContent).toBe('1 file · +1 −1');
    expect(container.querySelector('[data-review-source-note]')).toBeNull();

    // Choosing a different base refetches Branch with that explicit base.
    chooseBase('release');
    await settle();
    expect(reviewChanges).toHaveBeenLastCalledWith('branch', 'release', SESSION_ID);
    expect(baseSelect().value).toBe('release');
    expect(container.querySelector('.review-diff-path')?.textContent).toBe(LONG_PATH);
  });

  it('shows per-source empty copy and resets source/base on close, reopen and session change', async () => {
    const emptyReview = (
      source: 'session' | 'uncommitted' | 'branch' | 'committed',
      base: string | null,
      label: string,
    ): SessionReview => ({
      session_id: SESSION_ID,
      baseline: null,
      source,
      base,
      label,
      current_branch: 'feature',
      bases: ['main', 'release'],
      is_git: true,
      files: [],
      totals: EMPTY_TOTALS,
    });
    vi.mocked(reviewChanges).mockImplementation((source = 'session', base = null) => {
      if (source === 'uncommitted') {
        return Promise.resolve(emptyReview('uncommitted', null, 'Working tree'));
      }
      if (source === 'branch') {
        const resolved = base ?? 'main';
        return Promise.resolve(emptyReview('branch', resolved, `vs ${resolved}`));
      }
      return Promise.resolve(emptyReview('session', null, 'Session'));
    });
    await renderPanel();
    expect(container.querySelector('.review-empty-title')?.textContent).toBe(
      'No session changes yet.',
    );

    act(() => sourceTab('uncommitted').click());
    await settle();
    expect(container.querySelector('.review-empty-title')?.textContent).toBe(
      'Working tree is clean.',
    );
    expect(container.querySelector('[data-review-empty]')?.getAttribute('data-review-empty')).toBe(
      'uncommitted',
    );

    act(() => sourceTab('branch').click());
    await settle();
    expect(container.querySelector('.review-empty-title')?.textContent).toBe(
      'No changes against main.',
    );
    chooseBase('release');
    await settle();
    expect(container.querySelector('.review-empty-title')?.textContent).toBe(
      'No changes against release.',
    );

    // Closing resets source + base; reopening starts at Session again.
    await rerender({ open: false });
    await rerender({ open: true });
    expect(sourceTab('session').getAttribute('aria-pressed')).toBe('true');
    expect(container.querySelector('[data-testid="review-base-select"]')).toBeNull();
    expect(reviewChanges).toHaveBeenLastCalledWith('session', null, SESSION_ID);

    // A session switch also resets to Session / automatic base.
    act(() => sourceTab('branch').click());
    await settle();
    chooseBase('release');
    await settle();
    expect(baseSelect().value).toBe('release');
    const nextSession = '22222222-2222-4222-8222-222222222222';
    await rerender({ sessionId: nextSession });
    expect(sourceTab('session').getAttribute('aria-pressed')).toBe('true');
    expect(container.querySelector('[data-testid="review-base-select"]')).toBeNull();
    expect(reviewChanges).toHaveBeenLastCalledWith('session', null, nextSession);
  });

  it('disables Git sources on non-Git workspaces and Branch when there is no base', async () => {
    vi.mocked(reviewChanges).mockResolvedValueOnce({
      ...REVIEW,
      is_git: false,
      bases: [],
      current_branch: null,
    });
    await renderPanel();
    expect(sourceTab('uncommitted').disabled).toBe(true);
    expect(sourceTab('branch').disabled).toBe(true);
    expect(container.querySelector('[data-review-source-note]')?.textContent).toBe(
      'Not a git repository.',
    );
    act(() => sourceTab('uncommitted').click());
    await settle();
    expect(reviewChanges).toHaveBeenCalledTimes(1);
    expect(sourceTab('session').getAttribute('aria-pressed')).toBe('true');

    // A Git repo with no candidate base: Uncommitted works, Branch is disabled.
    const nextSession = '22222222-2222-4222-8222-222222222222';
    vi.mocked(reviewChanges).mockResolvedValueOnce({
      ...REVIEW,
      session_id: nextSession,
      is_git: true,
      bases: [],
      current_branch: 'main',
      files: [],
      totals: EMPTY_TOTALS,
    });
    await rerender({ sessionId: nextSession });
    expect(sourceTab('uncommitted').disabled).toBe(false);
    expect(sourceTab('branch').disabled).toBe(true);
    expect(container.querySelector('[data-review-source-note]')?.textContent).toBe(
      'No base branch available.',
    );
    act(() => sourceTab('branch').click());
    await settle();
    expect(reviewChanges).toHaveBeenLastCalledWith('session', null, nextSession);
    act(() => sourceTab('uncommitted').click());
    await settle();
    expect(reviewChanges).toHaveBeenLastCalledWith('uncommitted', null, nextSession);
  });

  it('shows an error for the selected source and Retry refetches that source', async () => {
    let failOnce = true;
    vi.mocked(reviewChanges).mockImplementation((source = 'session') => {
      if (source === 'uncommitted') {
        if (failOnce) {
          failOnce = false;
          return Promise.reject(new Error('Git is not available.'));
        }
        return Promise.resolve(gitReview());
      }
      return Promise.resolve(REVIEW);
    });
    await renderPanel();
    act(() => sourceTab('uncommitted').click());
    await settle();
    expect(container.querySelector('.review-state-error')?.textContent).toContain(
      'Git is not available.',
    );
    // The selector stays available so the user can switch back or retry.
    expect(sourceTab('uncommitted').getAttribute('aria-pressed')).toBe('true');
    clickRetry();
    await settle();
    expect(reviewChanges).toHaveBeenLastCalledWith('uncommitted', null, SESSION_ID);
    expect(container.querySelectorAll('.review-row')).toHaveLength(2);
    expect(container.querySelector('.review-state-error')).toBeNull();
  });


  it.each([
    '/Users/sample/private project/<script>marker()</script>.ts',
    'C:\\Users\\sample\\private project\\note.md',
  ])('keeps the diagnostic path out of alerts and preserves the disclosure across ordinary renders (%s)', async path => {
    const message = 'Could not read ' + path + '\n  more details\n' + 'x'.repeat(500);
    await renderPanel();
    const panel = slot();
    vi.mocked(reviewChanges).mockRejectedValueOnce(message);
    act(() => action('Refresh changes').click());
    await settle();
    const block = panel.querySelector<HTMLElement>('.review-state-error')!;
    const alerts = block.querySelectorAll('[role="alert"]');
    expect(alerts).toHaveLength(1);
    expect(alerts[0].textContent).toBe('Couldn’t load changes.');
    const details = block.querySelector('details')!;
    const summary = details.querySelector('summary')!;
    const content = details.querySelector('pre')!;
    expect(summary.textContent).toBe('Technical details');
    expect(details.open).toBe(false);
    expect(content.textContent).toBe(message);
    expect(content.closest('[role="alert"], [role="status"], [aria-live]')).toBeNull();
    expect(content.querySelector('script')).toBeNull();
    const enter = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true });
    act(() => { summary.focus(); summary.dispatchEvent(enter); });
    expect(enter.defaultPrevented).toBe(false);
    act(() => summary.click());
    expect(details.open).toBe(true);
    act(() => content.focus());
    await rerender({ expanded: true });
    expect(panel.querySelector('details.review-state-detail')).toBe(details);
    expect(document.activeElement).toBe(content);
    expect(details.open).toBe(true);
    expect(vi.mocked(reviewChanges)).toHaveBeenCalledTimes(2);
    pressEscape(content);
    expect(onClose).not.toHaveBeenCalled();
    expect(details.open).toBe(false);
    expect(document.activeElement).toBe(summary);
    act(() => summary.click());
    const retry = block.querySelector('button')!;
    act(() => retry.focus());
    clickRetry();
    await settle();
    expect(slot()).toBe(panel);
    expect(document.activeElement).toBe(panel);
    expect(panel.querySelector('.review-state-error')).toBeNull();
    expect(panel.textContent).not.toContain(path);
    expect(vi.mocked(reviewChanges)).toHaveBeenCalledTimes(3);
  });

  it('starts each new diagnostic closed and leaves later focus alone while retrying', async () => {
    vi.mocked(reviewChanges).mockRejectedValueOnce('First private detail');
    await renderPanel();
    const panel = slot();
    act(() => panel.querySelector<HTMLElement>('.review-state-error summary')!.click());
    expect(panel.querySelector('details[open]')).not.toBeNull();
    let finish!: (problem: Error) => void;
    vi.mocked(reviewChanges).mockReturnValueOnce(new Promise((_resolve, reject) => { finish = reject; }));
    act(() => panel.querySelector<HTMLButtonElement>('.review-state-error button')!.focus());
    clickRetry();
    await settle();
    const later = sourceTab('session');
    act(() => later.focus());
    await act(async () => finish(new Error('Other detail')));
    expect(slot()).toBe(panel);
    expect(document.activeElement).toBe(later);
    expect(panel.querySelector('.review-state-error [role="alert"]')?.textContent).toBe('Couldn’t load changes.');
    const details = panel.querySelector<HTMLDetailsElement>('details.review-state-detail')!;
    expect(details.open).toBe(false);
    expect(details.querySelector('pre')?.textContent).toBe('Other detail');
    expect(panel.textContent).not.toContain('First private detail');
  });

  it('drops stale responses from earlier source switches', async () => {
    let resolveUncommitted: (value: SessionReview) => void = () => undefined;
    const pendingUncommitted = new Promise<SessionReview>((resolve) => {
      resolveUncommitted = resolve;
    });
    vi.mocked(reviewChanges).mockImplementation((source = 'session') => {
      if (source === 'uncommitted') return pendingUncommitted;
      if (source === 'branch') {
        return Promise.resolve(
          gitReview({
            source: 'branch',
            base: 'main',
            label: 'vs main',
            files: [FILES[0]],
          }),
        );
      }
      return Promise.resolve(REVIEW);
    });
    await renderPanel();
    act(() => sourceTab('uncommitted').click());
    await act(async () => {
      await Promise.resolve();
    });
    act(() => sourceTab('branch').click());
    await settle();
    expect(sourceTab('branch').getAttribute('aria-pressed')).toBe('true');
    expect(container.querySelector('.review-summary')?.textContent).toBe('1 file · +1 −1');
    expect(container.querySelectorAll('.review-row')).toHaveLength(1);

    // The late Uncommitted response must not overwrite the Branch review.
    await act(async () => {
      resolveUncommitted(gitReview());
      await pendingUncommitted;
      await Promise.resolve();
    });
    await settle();
    expect(sourceTab('branch').getAttribute('aria-pressed')).toBe('true');
    expect(container.querySelectorAll('.review-row')).toHaveLength(1);
    expect(container.querySelector('.review-summary')?.textContent).toBe('1 file · +1 −1');
  });

  it('quotes a file whose name contains repeated spaces with its verified range', async () => {
    const path = 'src/route  2\u00a0🦊.ts';
    const diff = MODIFIED_DIFF.replaceAll(LONG_PATH, path);
    vi.mocked(reviewChanges).mockResolvedValueOnce(gitReview({ files: [reviewFile(path, 'modified', diff, 1, 1)] }));
    await renderPanel();
    const selected = Array.from(container.querySelectorAll('.review-diff .diff-text'))
      .find(node => node.textContent === LONG_LINE)!;
    selectDiffLine(selected);
    act(() => action('Quote selection').click());
    expect(onQuote).toHaveBeenCalledWith({
      role: 'review', text: LONG_LINE, turnId: '', messageId: null, detail: path + ':2 (new)',
    });
  });

  it('keeps T49 quote selection working inside a Git source diff', async () => {
    vi.mocked(reviewChanges).mockImplementation((source = 'session') => {
      if (source === 'uncommitted') return Promise.resolve(gitReview({ files: [FILES[0]] }));
      return Promise.resolve(REVIEW);
    });
    await renderPanel();
    act(() => sourceTab('uncommitted').click());
    await settle();
    const line = Array.from(container.querySelectorAll('.review-diff .diff-text')).find(
      (node) => node.textContent === LONG_LINE,
    );
    if (line == null) throw new Error('Missing diff text node');
    selectDiffLine(line);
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
  });
});


describe('Review from an active Files status marker', () => {
  const target = { expectedWorkspace: '/project', statusTicket: '11111111-1111-4111-a111-111111111111', path: LONG_PATH };
  const focused = (): SessionReview => ({
    ...REVIEW, files: [FILES[0]], source: 'uncommitted', is_git: true,
    totals: { ...REVIEW.totals, files: 1, truncated: false },
  });
  const fileProps = () => {
    const anchor = document.createElement('button');
    container.before(anchor);
    anchor.focus();
    return { fileRequest: { target, sessionId: SESSION_ID, anchor }, workspacePath: target.expectedWorkspace };
  };
  const diff = () => container.querySelector<HTMLElement>('[data-review-diff]');
  const all = () => container.querySelector<HTMLButtonElement>('[aria-label="Show all uncommitted changes"]')!;

  it('requests only the selected change, focuses it and waits for explicit full review', async () => {
    const input = fileProps();
    const onShowAll = vi.fn();
    vi.mocked(reviewChanges).mockResolvedValue(focused());
    await renderPanel({ ...input, onShowAll });
    expect(reviewChanges).toHaveBeenCalledTimes(1);
    expect(reviewChanges).toHaveBeenCalledWith('uncommitted', null, SESSION_ID, false, target);
    expect(diff()?.dataset.reviewPath).toBe(LONG_PATH);
    expect(document.activeElement).toBe(diff());
    for (const action of ['review-export-patch', 'review-export-file-patch']) {
      expect(container.querySelector<HTMLButtonElement>('[data-testid="' + action + '"]')?.disabled).toBe(true);
    }
    await rerender({ refreshKey: 1 });
    expect(reviewChanges).toHaveBeenCalledTimes(2);
    expect(reviewChanges).toHaveBeenLastCalledWith('uncommitted', null, SESSION_ID, false, target);
    act(() => all().click());
    expect(onShowAll).toHaveBeenCalledTimes(1);
    vi.mocked(reviewChanges).mockResolvedValue({ ...REVIEW, source: 'uncommitted', is_git: true });
    await rerender({ fileRequest: undefined });
    expect(reviewChanges).toHaveBeenLastCalledWith('uncommitted', null, SESSION_ID);
    expect(diff()?.dataset.reviewPath).toBe(LONG_PATH);
    input.fileRequest.anchor.remove();
  });

  it('never uses memory for a single Files request or changes a choice just by showing all', async () => {
    vi.mocked(reviewChanges).mockImplementation(async (source = 'session', _base, _session, _ignore, one) =>
      one ? focused() : gitReview({ source, files: FILES }));
    await renderPanel({ workspacePath: '/project', sessionCreatedAt: 8, fileMemory: new Map() });
    act(() => sourceTab('uncommitted').click());
    await settle();
    act(() => action('Next changed file').click());
    const picked = FILES[1]!.path;
    expect(diff()?.dataset.reviewPath).toBe(picked);
    const input = fileProps();
    await rerender(input);
    expect(diff()?.dataset.reviewPath).toBe(LONG_PATH);
    await rerender({ fileRequest: undefined });
    expect(diff()?.dataset.reviewPath).toBe(LONG_PATH);
    await rerender({ open: false });
    await rerender({ open: true });
    act(() => sourceTab('uncommitted').click());
    await settle();
    expect(diff()?.dataset.reviewPath).toBe(picked);
    input.fileRequest.anchor.remove();
  });

  it('never shows a sibling, rename, clipped or stale change, even on refresh', async () => {
    const input = fileProps();
    const current = focused();
    const wrong: SessionReview[] = [
      { ...current, session_id: 'different' }, { ...current, source: 'branch' },
      { ...current, files: [] }, { ...current, files: [FILES[1]] },
      { ...current, files: [FILES[0], FILES[0]] },
      { ...current, files: [{ ...FILES[0], truncated: true }] },
      { ...current, totals: { ...current.totals, truncated: true } },
      { ...current, files: [{ ...FILES[0], status: 'renamed', old_path: 'older.txt' }] },
      { ...current, files: [{ ...FILES[0], old_path: 'copy.txt' }] },
      { ...current, files: [{ ...FILES[0], binary: true }] },
      { ...current, files: [{ ...FILES[0], path: LONG_PATH.toUpperCase() }] },
    ];
    vi.mocked(reviewChanges).mockResolvedValueOnce(current);
    await renderPanel({ ...input, onShowAll: vi.fn() });
    expect(diff()).not.toBeNull();
    let tick = 0;
    for (const value of wrong) {
      vi.mocked(reviewChanges).mockResolvedValueOnce(value);
      await rerender({ refreshKey: ++tick });
      expect(diff()).toBeNull();
      expect(container.querySelector('[data-review-index]')).toBeNull();
      expect(container.textContent).toContain('Refresh Files');
      expect(all().disabled).toBe(true);
    }
    vi.mocked(reviewChanges).mockRejectedValueOnce(new Error('private target details'));
    await rerender({ refreshKey: ++tick });
    expect(container.textContent).not.toContain('private target details');
    expect(diff()).toBeNull();
    input.fileRequest.anchor.remove();
  });

  it('rejects stale workspaces and invalid files before reading and ignores a late response', async () => {
    const input = fileProps();
    await renderPanel({ ...input, workspacePath: '/other' });
    expect(reviewChanges).not.toHaveBeenCalled();
    for (const path of ['.private', '/outside', 'C:/other', '../file', 'src/.hidden']) {
      await rerender({ ...input, fileRequest: { ...input.fileRequest, target: { ...target, path } } });
      expect(reviewChanges).not.toHaveBeenCalled();
    }
    let complete!: (review: SessionReview) => void;
    vi.mocked(reviewChanges).mockReturnValueOnce(new Promise(done => { complete = done; }));
    await rerender(input);
    expect(reviewChanges).toHaveBeenCalledTimes(1);
    await rerender({ workspacePath: '/other' });
    complete(focused());
    await settle();
    expect(diff()).toBeNull();
    expect(container.textContent).toContain('Refresh Files');
    expect(reviewChanges).toHaveBeenCalledTimes(1);
    input.fileRequest.anchor.remove();
  });
});
