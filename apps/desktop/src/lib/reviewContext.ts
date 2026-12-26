import { useLayoutEffect, useMemo, useRef, useState, type RefObject } from 'react';
import { readReviewContext, type ReviewFile, type SessionReview } from '../contract';
import { hasCodeSelection } from './reviewLayoutView';

type Owner = { file: ReviewFile; ticket: string };
type View = { file: ReviewFile; diff: string };
type Result = { owner: Owner; pending?: boolean; view?: View; message?: string };

// The host is authoritative for path, mode and permission checks. Skip
// offering context for comparisons we already know cannot be expanded.
function ownerFor(review: SessionReview | null, file: ReviewFile | null): Owner | null {
  if (!review?.review_ticket || review.source === 'committed' ||
      review.ignore_whitespace || !file || file.status !== 'modified' ||
      file.old_path || file.binary || file.truncated || !file.diff || !(file.additions || file.deletions) ||
      file.path.split('/').some((part) => !part || part.startsWith('.')) ||
      review.files.filter((entry) => entry.path === file.path).length !== 1 ||
      !/^index [0-9a-f]+\.\.[0-9a-f]+ 100(?:644|755)$/m.test(file.diff)) return null;
  return { file, ticket: review.review_ticket };
}

// Keep a visible change at its current height when inserting/removing rows.
// A pending request must not carry stale scroll coordinates across a pan.
function rememberRow(pane: HTMLElement) {
  const frame = getComputedStyle(pane).overflowY === 'visible' ? pane.closest<HTMLElement>('.review-panel') : pane;
  const head = pane.querySelector<HTMLElement>('.review-diff-head');
  if (!frame || !head || !frame.offsetHeight) return null;
  const bottom = frame.getBoundingClientRect().bottom;
  const top = head.getBoundingClientRect().bottom;
  for (const row of pane.querySelectorAll<HTMLElement>('.diff-line-add, .diff-line-remove')) {
    const bounds = row.getBoundingClientRect();
    if (bounds.bottom <= top || bounds.top >= bottom) continue;
    const key = row.dataset.reviewAnchor;
    if (!key || !/^(old|new):\d+$/.test(key)) continue;
    return () => {
      const next = pane.querySelector<HTMLElement>('[data-review-anchor="' + key + '"]');
      if (!next || !frame.offsetHeight) return;
      const scale = frame.getBoundingClientRect().height / frame.offsetHeight || 1;
      frame.scrollTop += (next.getBoundingClientRect().top - bounds.top) / scale;
    };
  }
  return null;
}

export function useReviewContext(
  review: SessionReview | null,
  file: ReviewFile | null,
  pane: RefObject<HTMLElement | null>,
  blocked: boolean,
) {
  const owner = useMemo(() => ownerFor(review, file), [review, file]);
  const [result, setResult] = useState<Result | null>(null);
  const live = owner && result?.owner === owner ? result : null;
  const pending = useRef<Result | null>(null);
  const align = useRef<(() => void) | null>(null);

  useLayoutEffect(() => {
    // Retire a request even on A → B → A. Do not revive a body from a
    // collapsed file, an earlier document, or another active chat.
    setResult(null);
    return () => {
      pending.current = null;
      align.current = null;
    };
  }, [owner]);
  useLayoutEffect(() => {
    if (blocked && pending.current) {
      pending.current = null;
      setResult(null);
    }
  }, [blocked]);
  useLayoutEffect(() => {
    align.current?.();
    align.current = null;
  }, [live?.view]);

  function toggle() {
    if (!owner || blocked || !pane.current) return;
    if (pending.current) {
      pending.current = null;
      setResult(null);
      return;
    }
    if (hasCodeSelection(pane.current)) return;
    if (live?.view) {
      align.current = rememberRow(pane.current);
      setResult(null);
      return;
    }
    const request = { owner, pending: true };
    pending.current = request;
    setResult(request);
    void readReviewContext(owner.ticket, owner.file.path).then((diff) => {
      if (pending.current !== request) return;
      pending.current = null;
      if (!pane.current || hasCodeSelection(pane.current)) {
        setResult(null);
      } else if (diff === null) {
        setResult({ owner, message: 'All lines are already shown.' });
      } else {
        align.current = rememberRow(pane.current);
        setResult({ owner, view: { file: owner.file, diff } });
      }
    }, (error: unknown) => {
      if (pending.current !== request) return;
      pending.current = null;
      const changed = 'The review changed. Refresh Review and try again.';
      const message = error instanceof Error ? error.message : error;
      setResult({ owner, message: message === changed ? changed : 'Full context is unavailable for this file.' });
    });
  }
  return {
    available: !!owner,
    view: live?.view,
    pending: !!live?.pending,
    blocked,
    toggle,
    message: live?.pending ? 'Checking the current file…' : live?.message,
    title: blocked ? 'Finish editing or clear the selection before changing context'
      : live?.pending ? 'Cancel loading unchanged lines'
        : live?.view ? 'Hide unchanged lines' : 'Show unchanged lines in this file',
  };
}
