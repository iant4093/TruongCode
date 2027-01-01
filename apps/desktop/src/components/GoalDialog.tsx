import { useEffect, useLayoutEffect, useMemo, useRef, useState, type MouseEvent } from 'react';
import { Target, X } from 'lucide-react';
import {
  cancelGoalReview, pauseGoal, prepareGoal, readGoal,
  type AsideTarget, type GoalAction, type GoalApproval, type GoalPreview, type GoalView,
} from '../contract';
import { useDialogKeyboard } from '../lib/dialogKeyboard';
import { reviewRates } from '../lib/sideQuestion';
import { reviewAtEnd } from '../lib/reviewScroll';
import {
  goalApprovalTarget, goalContext, goalError, goalFailure, goalLabel, validGoalView, type GoalSession,
} from '../lib/goal';
import { getContextMenuRequest } from './ContextMenu';

interface StatusProps {
  target: AsideTarget | null;
  owner?: string;
  busy: boolean;
  revision: number;
}

const readTimeout = 15_000;
const readBackoff = [1_000, 2_000, 4_000];
const staleRead = 'The chat or its settings changed. Review the goal again.';

// An active turn can finish while its snapshot is being read. Only status
// reads can be retried. No approval or action is ever replayed from here.
export function useGoalStatus({ target, owner, busy, revision }: StatusProps) {
  const key = JSON.stringify([target, owner, busy, revision]);
  // Returning to the same tab must still wait for a fresh read.
  const route = useMemo(() => ({ key }), [key]);
  const [result, setResult] = useState<{ route: typeof route; view: GoalView | null }>();
  useEffect(() => {
    const chat = target;
    setResult(undefined);
    if (!chat) return;
    let attempt = 0;
    let retries = 0;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const refresh = async () => {
      const current = ++attempt;
      function failed(transient: boolean) {
        if (current !== attempt) return;
        ++attempt;
        clearTimeout(timer);
        const delay = transient ? readBackoff[retries++] : undefined;
        if (delay === undefined) {
          setResult({ route, view: null });
          return;
        }
        // Even a previously valid Pause button no longer owns a turn.
        setResult(undefined);
        timer = setTimeout(refresh, delay);
      }
      timer = setTimeout(() => failed(true), readTimeout);
      try {
        const view = await readGoal(chat);
        if (current !== attempt) return;
        if (!validGoalView(view, chat)) return failed(false);
        clearTimeout(timer);
        retries = 0;
        setResult({ route, view });
        if (view.active_turn) timer = setTimeout(refresh, 3000);
      } catch (reason) {
        failed(reason === staleRead);
      }
    };
    void refresh();
    return () => {
      ++attempt;
      clearTimeout(timer);
    };
  }, [route]);
  return result?.route === route ? result.view : undefined;
}

export function GoalIndicator({ view, onOpen }: { view: GoalView; onOpen: (anchor: HTMLElement) => void }) {
  if (!view?.goal) return null;
  return (
    <button type="button" className="goal-indicator" aria-haspopup="dialog"
      aria-label={'Manage goal · ' + goalLabel(view)} onClick={(event) => onOpen(event.currentTarget)}>
      <Target size={14} aria-hidden="true" />
      <span>Goal · {goalLabel(view)}</span>
      <span className="muted">{view.goal.rounds} {view.goal.rounds === 1 ? 'check' : 'checks'}</span>
    </button>
  );
}

interface Props {
  session: GoalSession;
  busy: boolean;
  blocked?: string;
  current: () => boolean;
  canReview: () => boolean;
  onEdit: (text: string) => void;
  onApprove: (approval: GoalApproval, preview: GoalPreview) => Promise<void>;
  onClose: (completed?: GoalAction['kind'] | 'pause') => void;
}

type Review = {
  preview: GoalPreview;
  request: string;
  target: AsideTarget;
  status: GoalView | null | undefined;
  action: GoalAction;
};
type Pending = 'preparing' | 'changing' | 'pausing';

function revoke(request: string) {
  void cancelGoalReview(request).catch(() => undefined);
}

const labels: Record<GoalPreview['action'], string> = {
  start: 'Start goal', replace: 'Replace goal', clear: 'Clear goal', resume: 'Resume goal',
};

export function GoalDialog({ session, busy, blocked, current, canReview, onEdit, onApprove, onClose }: Props) {
  const { target, intent } = session;
  const [revision, setRevision] = useState(0);
  const first = 'effort' in target;
  const status = useGoalStatus({ target: first ? null : target, busy, revision });
  const loaded = first || !!status;
  const [objective, setObjective] = useState(session.objective);
  const [review, setReview] = useState<Review | null>(null);
  const [pending, setPending] = useState<Pending | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [ready, setReady] = useState(false);
  const dialog = useRef<HTMLDivElement>(null);
  const body = useRef<HTMLDivElement>(null);
  const composing = useRef(false);
  const mounted = useRef(false);
  const claim = useRef<string | null>(null);
  const changing = useRef(false);
  const painted = useRef<Review | null>(null);
  const owns = () => mounted.current && current();
  const goal = status?.goal;
  const active = !!status?.active_turn;
  const unavailable = blocked ?? (busy || active ? 'Finish or stop the current turn before changing the goal.' : undefined);
  const problem = goalError(objective);
  const preview = review?.preview;

  function discard() {
    const request = claim.current;
    claim.current = null;
    painted.current = null;
    if (request) revoke(request);
  }

  function close() {
    if (!owns() || changing.current) return;
    discard();
    onClose();
  }

  useDialogKeyboard(dialog, {
    cycleTab: true,
    blocked: () => composing.current || !!getContextMenuRequest(),
    onCancel: close,
  });
  useLayoutEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; discard(); };
  }, []);

  function readable() {
    const node = body.current;
    return !!node && !document.hidden && node.clientHeight > 0 && reviewAtEnd(node);
  }

  // Require a newly painted, visible approval and a complete pass through
  // long reviews. Holding Enter, restoring a tab or calling click() from
  // script cannot confirm a goal.
  useLayoutEffect(() => {
    const node = body.current;
    if (!node) return;
    node.scrollTop = 0;
    composing.current = false;
    if (!review) {
      if (loaded && !pending) {
        const selector = intent === 'set' || (intent === 'status' && !goal) ? 'textarea' : '[data-intent="' + intent + '"]';
        (dialog.current?.querySelector<HTMLElement>(selector + ':enabled') ?? node).focus({ preventScroll: false });
      }
      return;
    }
    node.focus({ preventScroll: true });
    let frame = 0;
    const measure = () => {
      if (painted.current === review) setReady(readable());
    };
    const paint = () => {
      painted.current = null;
      setReady(false);
      cancelAnimationFrame(frame);
      if (!document.hidden) frame = requestAnimationFrame(() => {
        frame = requestAnimationFrame(() => {
          painted.current = review;
          measure();
        });
      });
    };
    paint();
    const observer = typeof ResizeObserver !== 'undefined' ? new ResizeObserver(measure) : null;
    observer?.observe(node);
    document.addEventListener('visibilitychange', paint);
    return () => {
      observer?.disconnect();
      document.removeEventListener('visibilitychange', paint);
      cancelAnimationFrame(frame);
      painted.current = null;
    };
  }, [review, loaded, intent]);

  function edit(message: string | null = null) {
    discard();
    setPending(null);
    setReview(null);
    setReady(false);
    setError(message);
    if (message) setRevision((n) => n + 1);
  }

  useLayoutEffect(() => {
    if (review && !changing.current && (unavailable || status !== review.status)) {
      edit('The chat changed. Review the goal again.');
    }
  }, [status, unavailable, review]);

  async function prepare(action: GoalAction) {
    if (!owns() || !canReview() || unavailable || !loaded || claim.current || changing.current ||
        composing.current || (first && action.kind !== 'set') || (action.kind === 'set' && (!objective.trim() || problem))) return;
    if (typeof globalThis.crypto?.randomUUID !== 'function') {
      setError('A secure review could not be created.');
      return;
    }
    const request = crypto.randomUUID();
    claim.current = request;
    setError(null);
    setPending('preparing');
    try {
      const result = await prepareGoal({
        target, request_id: request, context: goalContext, expected_revision: status?.goal?.revision ?? null, action,
      });
      if (!owns() || claim.current !== request) return revoke(request);
      const verified = goalApprovalTarget(result, target, status, action);
      if (!canReview() || !verified) throw new Error();
      setReview({ preview: result, request, target: verified, status, action });
      setPending(null);
    } catch (reason) {
      if (owns() && claim.current === request) edit(goalFailure(reason));
      else revoke(request);
    }
  }

  async function confirm(event: MouseEvent<HTMLButtonElement>) {
    if (!event.isTrusted || !review || !owns() || changing.current || !canReview() ||
        painted.current !== review || claim.current !== review.request || unavailable ||
        !ready || !readable() || review.status !== status || getContextMenuRequest()) return;
    changing.current = true;
    setPending('changing');
    try {
      await onApprove({
        target: review.target, request_id: review.request, review_id: review.preview.review_id, context: goalContext,
      }, review.preview);
      claim.current = null;
      // The host returns success only after committing this exact prompt or clear.
      onClose(review.action.kind);
    } catch (reason) {
      changing.current = false;
      if (owns()) edit(goalFailure(reason, true));
    }
  }

  async function pause(event: MouseEvent<HTMLButtonElement>) {
    if (first || !event.isTrusted || !owns() || !status?.active_turn || changing.current || document.hidden) return;
    changing.current = true;
    setPending('pausing');
    try {
      if (!await pauseGoal(target, status.active_turn)) throw new Error();
      onClose('pause');
    } catch {
      changing.current = false;
      if (owns()) edit('Couldn’t pause the running goal. Check its status again.');
    }
  }

  return (
    <div className="modal-backdrop" onMouseDown={(event) => { if (event.target === event.currentTarget) close(); }}>
      <div ref={dialog} className="panel confirm-dialog goal-dialog" role="dialog" aria-modal="true"
        aria-labelledby="goal-title" onKeyDownCapture={(event) => {
          if (event.repeat && (event.key === 'Enter' || event.key === ' ') && event.target instanceof HTMLButtonElement) {
            event.preventDefault();
          }
        }}>
        <header>
          <Target size={16} aria-hidden="true" />
          <h3 id="goal-title">{preview ? 'Review goal' : 'Chat goal'}</h3>
          <button type="button" className="icon-button" onClick={close} disabled={changing.current} aria-label="Close goal">
            <X size={16} aria-hidden="true" />
          </button>
        </header>
        <div className="goal-body" role="region" aria-label={preview ? 'Goal review' : 'Goal details'}
          ref={body} tabIndex={0} onScroll={() => { if (review && painted.current === review) setReady(readable()); }}>
          {error && <p className="goal-error" role="alert">{error}</p>}
          {preview ? (
            <>
              <strong>{labels[preview.action]}</strong>
              <pre aria-label="Reviewed objective">{preview.objective}</pre>
              {preview.action === 'clear' ? <p>Remove this saved goal and its progress. The chat history stays here.</p> : (
                <>
                  {preview.action === 'replace' && <p>This replaces the saved objective and resets its progress.</p>}
                  {preview.action === 'resume' && <p>This starts a fresh budget of checks for the paused goal.</p>}
                  <p><strong>{preview.provider} · {preview.model}</strong></p>
                  {first && (
                    <p>New chat in <strong>{target.chat.workspace}</strong><br />
                      Agent {target.chat.agent} · {target.mode} mode · {target.effort} effort · Ask access</p>
                  )}
                  <p>The objective will be added to this chat. The model may continue working and run up to{' '}
                    <strong>{preview.max_checks} extra checks</strong> on the objective and final answers without tools.
                    Normal permission prompts still apply. The goal won’t resume on its own.</p>
                  <p>Extra calls can cost more. {reviewRates(preview)}</p>
                </>
              )}
            </>
          ) : loaded ? (
            <>
              {status && goal && (
                <>
                  <strong>{goalLabel(status)} · {goal.rounds} {goal.rounds === 1 ? 'check' : 'checks'}</strong>
                  <pre className="goal-detail" role="region" tabIndex={0} aria-label="Saved objective">{goal.objective}</pre>
                  {!active && goal.reason && <p className="goal-detail" role="region" tabIndex={0} aria-label="Goal progress">{goal.reason}</p>}
                  {!active && (
                    <div className="goal-actions">
                      {!goal.complete && <button type="button" className="button" data-intent="resume"
                        disabled={!!pending || !!unavailable} onClick={() => prepare({ kind: 'resume' })}>Resume…</button>}
                      <button type="button" className="button" data-intent="clear" disabled={!!pending || !!unavailable}
                        onClick={() => prepare({ kind: 'clear' })}>Clear…</button>
                    </div>
                  )}
                </>
              )}
              {first ? <p>A new chat will be saved only after you approve this goal.</p>
                : !goal && <p>No goal is saved for this chat.</p>}
              {unavailable && !active && <p role="status">{unavailable}</p>}
              {!active && (
                <>
                  <label htmlFor="goal-text">{goal ? 'New objective' : 'Objective'}</label>
                  <textarea id="goal-text" className="text-input" rows={4} value={objective} disabled={!!pending}
                    spellCheck={false} autoComplete="off" autoCorrect="off" autoCapitalize="none"
                    placeholder="What should be complete when the agent stops?"
                    aria-invalid={!!problem} onCompositionStart={() => { composing.current = true; }}
                    onCompositionEnd={() => { composing.current = false; }}
                    onChange={(event) => {
                      const next = event.target.value;
                      setObjective(next);
                      setError(null);
                      onEdit(next);
                    }} />
                  {problem && <p className="goal-error" role="alert">{problem}</p>}
                  <p>Review the model, permissions and extra charges before starting.</p>
                </>
              )}
            </>
          ) : status === null ? <p role="alert">Unable to verify this chat’s goal.</p> : <p role="status">Loading goal…</p>}
        </div>
        <footer>
          {pending ? <span role="status">{pending === 'preparing' ? 'Preparing review…' :
            pending === 'pausing' ? 'Pausing goal…' : 'Saving change…'}</span> : preview ? (
            <>
              <button type="button" className="button" onClick={() => edit()}>Back</button>
              <button type="button" className="button button-primary" disabled={!ready} onClick={confirm}>
                {ready ? labels[preview.action] : 'Scroll to review'}
              </button>
            </>
          ) : !loaded ? <button type="button" className="button" disabled={status === undefined}
            onClick={() => setRevision((n) => n + 1)}>Reload</button>
          : active ? <button type="button" className="button" onClick={pause} data-intent="pause">Pause goal</button>
          : <button type="button" className="button button-primary" onClick={() => prepare({ kind: 'set', objective })}
            disabled={!objective.trim() || !!problem || !!unavailable}>{goal ? 'Review replacement' : 'Review goal'}</button>}
        </footer>
      </div>
    </div>
  );
}
