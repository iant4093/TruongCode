import { useLayoutEffect, useRef, useState } from 'react';
import type { SettingsOverview } from '../contract';
import {
  APPROVAL_LIFETIME, readApprovalReview, removalConfirmed, reviewCurrent,
  type ApprovalCategory, type ApprovalReview, type ProjectApprovalControls,
} from '../lib/projectApprovals';

const unavailable = 'Could not verify saved approvals. Finish any running work and refresh to review them again.';

function approvals(count: number): string {
  return count + (count === 1 ? ' approval' : ' approvals');
}

export function ApprovalReviewCard({ controls, overview }: {
  controls: ProjectApprovalControls;
  overview: SettingsOverview;
}) {
  const { workspace, locked, pending } = controls;
  const [review, setReview] = useState<ApprovalReview | null>(null);
  const [confirm, setConfirm] = useState<ApprovalCategory | null>(null);
  const [notice, setNotice] = useState('');
  const inFlight = useRef<symbol | null>(null);
  const refresh = useRef<HTMLButtonElement>(null);
  const list = useRef<HTMLUListElement>(null);
  const cancel = useRef<HTMLButtonElement>(null);
  const from = useRef<HTMLButtonElement | null>(null);

  function clear(message: string) {
    if (list.current?.contains(document.activeElement)) refresh.current?.focus();
    setReview(null);
    setConfirm(null);
    setNotice(message);
  }

  // Discard the ticket even when the same workspace is revisited or refreshed.
  useLayoutEffect(() => {
    clear('');
    return () => { inFlight.current = null; };
  }, [workspace, overview, locked]);

  useLayoutEffect(() => {
    if (!review) return;
    const delay = Math.max(0, review.started + APPROVAL_LIFETIME - Date.now());
    const timer = window.setTimeout(() => clear('Review expired. Refresh to check saved approvals.'), delay);
    return () => window.clearTimeout(timer);
  }, [review]);

  useLayoutEffect(() => {
    if (confirm) cancel.current?.focus();
    else if (from.current) {
      from.current.focus();
      from.current = null;
    }
  }, [confirm]);

  async function load() {
    if (locked || pending || inFlight.current) return;
    const request = Symbol();
    inFlight.current = request;
    clear('Checking saved approvals…');
    const started = Date.now();
    const response = await controls.preview();
    if (request !== inFlight.current) return;
    inFlight.current = null;
    const result = readApprovalReview(response, started);
    if (!result) return clear(unavailable);
    setReview(result);
    setNotice(result.categories.length ? 'Choose a category to review before forgetting its approvals.' :
      'No saved approvals for this project.');
  }

  function valid(): boolean {
    if (locked || pending || inFlight.current || !review) return false;
    if (reviewCurrent(review.started)) return true;
    clear('Review expired. Refresh to check saved approvals.');
    return false;
  }

  async function forget(category: ApprovalCategory) {
    if (!review || category !== confirm || !review.categories.includes(category) || !valid()) return;
    const request = Symbol();
    inFlight.current = request;
    // The native ticket is single use, including when the reply is lost.
    clear('Forgetting saved approvals…');
    const result = await controls.forget(review.id, category.group);
    if (request !== inFlight.current) return;
    inFlight.current = null;
    setNotice(removalConfirmed(result, category)
      ? 'Forgot ' + approvals(category.count) + ' for ' + category.label + '.'
      : unavailable);
  }

  // WebKit can skip native buttons in normal Tab order without an explicit
  // tabIndex. Keep the confirmation reachable after focusing Cancel.
  return (
    <section className="card settings-approvals" aria-labelledby="project-approvals-title"
      onKeyDown={(event) => {
        if (event.key !== 'Escape' || !review || event.nativeEvent.isComposing ||
            event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
        event.stopPropagation();
        event.preventDefault();
        if (confirm) setConfirm(null);
        else clear('');
      }}>
      <div className="settings-approvals-line">
        <h3 className="settings-card-title" id="project-approvals-title">Saved project approvals</h3>
        <button type="button" tabIndex={0} className="button" ref={refresh} onClick={() => void load()}
          aria-disabled={pending || undefined} disabled={locked}>
          {review || notice ? 'Refresh approvals' : 'Review approvals'}
        </button>
      </div>
      <p className="muted">
        Forgetting “Always allow” choices won’t change global rules or chat access modes.
        It won’t stop actions that already started.
      </p>
      {!locked && <bdi className="mono">{workspace}</bdi>}
      <div role="status" className="muted">
        {locked ? 'Review is available when this project is ready and idle.' : notice}
      </div>
      {!locked && review && review.categories.length > 0 && (
        <ul ref={list} aria-label="Saved approval categories">
          {review.categories.map((category) => (
            <li key={category.group}>
              <div className="settings-approvals-line">
                <span><strong>{category.label}</strong> · {approvals(category.count)}</span>
                <button type="button" tabIndex={0} className="button" aria-expanded={confirm === category}
                  aria-label={'Forget ' + approvals(category.count) + ' for ' + category.label + '…'}
                  disabled={confirm !== null}
                  onClick={(event) => {
                    if (!valid()) return;
                    from.current = event.currentTarget;
                    setConfirm(category);
                  }}>
                  Forget…
                </button>
              </div>
              {confirm === category && (
                <div className="settings-approvals-confirm" role="group" aria-labelledby="approval-question">
                  <p id="approval-question">Forget {approvals(category.count)} for {category.label} in this project?</p>
                  <button type="button" tabIndex={0} className="button" ref={cancel} onClick={() => setConfirm(null)}>Cancel</button>
                  <button type="button" tabIndex={0} className="button button-danger-quiet"
                    aria-describedby="approval-question" onClick={() => void forget(category)}>
                    Forget approvals
                  </button>
                </div>
              )}
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
