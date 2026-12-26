import { useLayoutEffect, useMemo, useRef, useState, type RefObject } from 'react';
import { readCommittedReviewContext, readReviewContext, validNativeTicket, type ReviewFile, type SessionReview } from '../contract';
import { parseUnifiedDiff } from './diff';
import { reviewLocation, type ReviewView } from './reviewFileMemory';
import { hasCodeSelection } from './reviewLayoutView';
import { untrackedPath } from './reviewUntracked';
import { isTauri } from './tauri';
import { visibleWorkspacePath } from './visiblePath';
import { watchVisibility, windowVisible } from './visibility';

type Owner = { file: ReviewFile; ticket: string; committed: boolean };
type View = { file: ReviewFile; diff: string };
type Result = { owner: Owner; pending?: boolean; view?: View; message?: string };

// The host is authoritative for path, mode and permission checks. Skip
// offering context for comparisons we already know cannot be expanded.
function ownerFor(review: SessionReview | null, file: ReviewFile | null, view: ReviewView): Owner | null {
  if (!review?.review_ticket || review.source !== view.source ||
      review.ignore_whitespace || !file || file.status !== 'modified' ||
      file.old_path || file.binary || file.truncated || !file.diff || !(file.additions || file.deletions) ||
      file.path.split('/').some((part) => !part || part.startsWith('.')) ||
      review.files.filter((entry) => entry.path === file.path).length !== 1 ||
      !/^index [0-9a-f]+\.\.[0-9a-f]+ 100(?:644|755)$/m.test(file.diff)) return null;
  const committed = review.source === 'committed';
  if (committed && (!validNativeTicket(review.review_ticket) || !reviewLocation(view, review, true) ||
      file.old_path != null || file.binary !== false || file.truncated !== false ||
      !untrackedPath(file.path, false) || !visibleWorkspacePath(view.owner.workspace, file.path) ||
      /\.(?:docx?|docm|xlsx?|xlsm|pptx?|pptm|odt|ods|odp|pdf|pages|numbers|key)$/i.test(file.path) ||
      review.totals.truncated !== false || review.totals.files !== review.files.length || review.files.length > 200 ||
      !review.files.includes(file) || review.files.some(row => row.truncated !== false || row.old_path === file.path) ||
      !commitPatch(file, file.diff))) return null;
  return { file, ticket: review.review_ticket, committed };
}

// Display-only expansion may insert unchanged rows, never substitute a
// different file, hunk or revision. Check the same rows the viewer parses.
function commitPatch(file: ReviewFile, diff: string) {
  if (diff.length > 65536 || new TextEncoder().encode(diff).length > 65536 || !diff.endsWith('\n') ||
      /[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f\ud800-\udfff\uFFFD\u202a-\u202e\u2066-\u2069]|\r(?!\n)/u.test(diff)) {
    return null;
  }
  const [path, index, before, after, hunk] = diff.split('\n', 5);
  if (path !== 'diff --git a/' + file.path + ' b/' + file.path ||
      !/^index [0-9a-f]{4,64}\.\.[0-9a-f]{4,64} 100(?:644|755)$/.test(index) ||
      before?.replace(/\t$/, '') !== '--- a/' + file.path || after?.replace(/\t$/, '') !== '+++ b/' + file.path ||
      !hunk?.startsWith('@@ -')) return null;
  const [parsed, extra] = parseUnifiedDiff(diff);
  if (!parsed || extra || parsed.oldPath !== file.path || parsed.newPath !== file.path ||
      parsed.additions !== file.additions || parsed.deletions !== file.deletions ||
      parsed.hunks.some(h => h.oldCount !== h.lines.filter(l => l.oldLine !== null).length ||
        h.newCount !== h.lines.filter(l => l.newLine !== null).length)) return null;
  // The viewer also accepts headerless and partial previews. Neither is
  // a receipt for expanding a commit. Account for every original row.
  const rows = parsed.hunks.reduce((sum, h) =>
    sum + 1 + h.lines.length + h.lines.filter(line => line.noNewline).length, 4);
  return diff.split('\n').length === rows + 1 ? parsed : null;
}

function matchesCommit(file: ReviewFile, expanded: string) {
  const start = file.diff.indexOf('\n@@ ');
  if (!expanded.startsWith(file.diff.slice(0, start + 1))) return false;
  const full = commitPatch(file, expanded);
  const original = commitPatch(file, file.diff);
  if (!full || !original || full.hunks.length !== 1) return false;
  const hunk = full.hunks[0];
  const whole = (count: number) => (count > 0 ? '1,' : '0,') + count;
  if (hunk.header !== '@@ -' + whole(hunk.oldCount) + ' +' + whole(hunk.newCount) + ' @@' ||
      hunk.lines.length > 4096) return false;
  const expected = original.hunks.flatMap(h => h.lines);
  let seen = 0;
  for (const row of hunk.lines) {
    const next = expected[seen];
    if (next && row.kind === next.kind && row.newLine === next.newLine && row.oldLine === next.oldLine &&
        row.text === next.text && row.noNewline === next.noNewline) seen++;
    else if (row.kind !== 'context') return false;
  }
  return seen === expected.length;
}

function visibleCommit(pane: HTMLElement, owner: Owner) {
  return pane.isConnected && isTauri() && windowVisible() && pane.dataset.reviewPath === owner.file.path &&
    !pane.closest('[hidden], [inert], [aria-hidden="true"]') &&
    !document.querySelector('[aria-modal="true"], dialog[open]') &&
    pane.checkVisibility?.({ visibilityProperty: true }) !== false;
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
  view: ReviewView,
) {
  const owner = useMemo(() => ownerFor(review, file, view), [review, file, view]);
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
    if (!owner?.committed || !live?.pending) return;
    const retire = () => {
      if (pending.current && (!pane.current || !visibleCommit(pane.current, owner))) {
        pending.current = null;
        setResult(null);
      }
    };
    return watchVisibility(retire);
  }, [owner, live?.pending, pane]);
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
    if (owner.committed && !visibleCommit(pane.current, owner)) return;
    const request = { owner, pending: true };
    pending.current = request;
    setResult(request);
    const read = owner.committed ? readCommittedReviewContext : readReviewContext;
    void read(owner.ticket, owner.file.path).then((diff) => {
      if (pending.current !== request) return;
      pending.current = null;
      if (!pane.current || hasCodeSelection(pane.current) || (owner.committed && !visibleCommit(pane.current, owner))) {
        setResult(null);
      } else if (diff === null) {
        setResult({ owner, message: 'All lines are already shown.' });
      } else if (owner.committed && !matchesCommit(owner.file, diff)) {
        setResult({ owner, message: 'The review changed. Refresh Review and try again.' });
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
    message: live?.pending ? owner?.committed ? 'Checking the reviewed commit…' : 'Checking the current file…' : live?.message,
    title: blocked ? 'Finish editing or clear the selection before changing context'
      : live?.pending ? 'Cancel loading unchanged lines'
        : live?.view ? 'Hide unchanged lines'
          : owner?.committed ? 'Show unchanged lines from the reviewed commit' : 'Show unchanged lines in this file',
  };
}
