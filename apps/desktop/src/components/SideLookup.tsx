import { useLayoutEffect, useRef, useState, type MouseEvent } from 'react';
import { X } from 'lucide-react';
import {
  approveAsideLookup, askAsideLookup, prepareAsideLookup, type AsidePreview, type AsideTarget, type AsideThread,
} from '../contract';
import { reviewAtEnd } from '../lib/reviewScroll';
import {
  asideFailure, lookupReply, lookupReview, reviewRates, type LookupPlan, type LookupReview, type SideExchange,
} from '../lib/sideQuestion';
import { watchVisibility, windowVisible } from '../lib/visibility';
import { startSideRequest, type SideRequestInfo } from './SideRequest';
import { SideLiteral } from './SideLiteral';
import { getContextMenuRequest } from './ContextMenu';

export interface LookupView {
  request: string;
  thread: AsideThread;
  question: string;
  include: boolean;
  history: SideExchange[];
}

interface Props {
  view: LookupView;
  target: AsideTarget;
  current: () => boolean;
  onClose: () => void;
  onBack: (message?: string) => void;
  onAnswer: (text: string, reviewId: string, info: SideRequestInfo) => void;
}

type Proposal = { kind: 'proposal'; review: LookupReview; plan: LookupPlan };
type Phase = Proposal | { kind: 'review'; review: LookupReview } | { kind: 'preparing' | 'asking' | 'reading' };

function scope(phase: Phase): string {
  if (phase.kind === 'proposal') {
    const action = {
      read: 'Read a file or directory', list: 'List a directory', glob: 'Find matching paths',
      grep: 'Search files for literal text', webfetch: 'Fetch a web page',
    }[phase.plan.method];
    const effect = phase.plan.method === 'webfetch'
      ? 'This contacts the website directly and can reveal your network address. Check the full URL.'
      : 'Check both the requested and resolved locations in your workspace.';
    return action + ' once. ' + effect + '\nReview the result before sharing it with the model.';
  }
  if (phase.kind !== 'review') return '';
  const r = phase.review;
  const count = r.lookups.sources.length;
  const choices = r.lookups.choices.length
    ? 'Possible suggestions · ' + r.lookups.choices.join(', ') + '. Each lookup needs your approval.'
    : 'All three lookups used. Only an answer can be returned.';
  return [
    r.provider + ' · ' + r.model + ' · up to ' + r.output_limit.toLocaleString() + ' output tokens',
    reviewRates(r),
    'Chat excerpts · ' + r.excerpts + '   Previous exchanges · ' + r.exchanges + '   Quoted sources · ' + count,
    choices,
    count ? 'This is a new model request. It sends all the text below and may incur another charge.'
      : 'This sends the text below to the model and may incur a charge.',
  ].join('\n');
}

const stale = 'This review is no longer current. Review the question again.';

/** Each transition to a paid request or a read needs its own visible
 * review, fresh native receipt and independent user gesture. */
export function SideLookup({ view, target, current, onClose, onBack, onAnswer }: Props) {
  const { request, thread, question, include, history } = view;
  const [phase, setPhase] = useState<Phase>({ kind: 'preparing' });
  const [ready, setReady] = useState(false);
  const step = useRef(phase);
  const live = useRef(false);
  const preparation = useRef<Promise<AsidePreview> | null>(null);
  const seen = useRef(new Set([request, ...(thread.kind === 'follow' ? [thread.request_id, thread.review_id] : [])]
    .map(id => id.toLowerCase())));
  const body = useRef<HTMLDivElement>(null);
  const details = useRef<HTMLParagraphElement>(null);
  const literal = useRef<HTMLPreElement>(null);

  const summary = scope(phase);
  const proposal = phase.kind === 'proposal' ? phase.plan : null;
  const text = phase.kind === 'review' ? phase.review.body : proposal?.description;
  const open = () => live.current && current();
  function owned() {
    const dialog = body.current?.closest<HTMLElement>('[data-aside="lookup"]');
    return open() && dialog?.isConnected && !dialog.closest('[hidden],[inert],[aria-hidden="true"]') &&
      windowVisible() && document.hasFocus() && dialog.contains(document.activeElement) && !getContextMenuRequest();
  }

  function cancel(message?: string) {
    if (!open()) return;
    live.current = false;
    onBack(message);
  }

  function transition(next: Phase, nonce?: string) {
    if (nonce) {
      const key = nonce.toLowerCase();
      if (seen.current.has(key)) return cancel(stale);
      seen.current.add(key);
    }
    step.current = next;
    setReady(false);
    setPhase(next);
  }

  function showReview(value: AsidePreview, previous?: Proposal) {
    if (!owned()) return cancel(stale);
    const review = lookupReview(value, target, question, include, history, previous);
    if (!review) return cancel(asideFailure(null, !!previous));
    transition({ kind: 'review', review }, review.review_id);
  }

  useLayoutEffect(() => {
    live.current = true;
    body.current?.focus({ preventScroll: true });
    const invalidate = () => cancel(stale);
    const stop = watchVisibility(invalidate);
    window.addEventListener('blur', invalidate);
    // StrictMode can attach twice. Opening a review only prepares text.
    let active = true;
    const preview = preparation.current ??= Promise.resolve().then(() => {
      if (!owned()) throw new Error();
      return prepareAsideLookup(request, target, question, include, thread);
    });
    void preview.then(value => {
      if (active) showReview(value);
    }, error => { if (active) cancel(asideFailure(error, false)); });
    return () => {
      live.current = false;
      active = false;
      stop();
      window.removeEventListener('blur', invalidate);
    };
  }, []);

  function reviewed() {
    const node = body.current;
    const visible = (element: HTMLElement | null, expected: string) => element &&
      node?.contains(element) && element.childNodes.length === 1 && element.firstChild instanceof Text &&
      element.textContent === expected && !element.closest('[hidden],[inert],[aria-hidden="true"]') &&
      element.checkVisibility?.({ checkOpacity: true, checkVisibilityCSS: true }) !== false;
    return !!node && !!text && !!visible(literal.current, text) && !!visible(details.current, summary) &&
      reviewAtEnd(node);
  }

  useLayoutEffect(() => {
    const node = body.current;
    if (!node) return;
    node.scrollTop = 0;
    node.focus({ preventScroll: true });
    if (!text) return;
    const measure = () => setReady(reviewed());
    measure();
    if (typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(measure);
    observer.observe(node);
    return () => observer.disconnect();
  }, [phase]);

  async function confirm(event: MouseEvent<HTMLButtonElement>) {
    if (phase !== step.current || !ready || (phase.kind !== 'review' && phase.kind !== 'proposal') ||
        event.defaultPrevented || event.detail > 1 || event.button !== 0 ||
        event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
    const button = event.currentTarget;
    button.focus({ preventScroll: true });
    if (!owned() || document.activeElement !== button || !reviewed()) return cancel(stale);
    try {
      if (phase.kind === 'proposal') {
        transition({ kind: 'reading' });
        const review = await approveAsideLookup(request, phase.plan.approval_id);
        showReview(review, phase);
        return;
      }
      transition({ kind: 'asking' });
      const finish = startSideRequest(phase.review);
      const value = await askAsideLookup(request, phase.review.review_id);
      const info = finish();
      if (!owned()) return cancel(stale);
      const reply = lookupReply(value, phase.review);
      if (!reply) return cancel(asideFailure(null, true));
      if (reply.kind === 'answer') {
        live.current = false;
        onAnswer(reply.answer, phase.review.review_id, info);
      } else {
        transition({ kind: 'proposal', review: phase.review, plan: reply }, reply.approval_id);
      }
    } catch (error) {
      cancel(asideFailure(error, true));
    }
  }

  const action = phase.kind === 'review' ? (phase.review.lookups.sources.length ? 'Ask again' : 'Ask once')
    : proposal?.method === 'webfetch' ? 'Fetch once' : 'Read once';
  return (
    <>
      <header>
        <h3 id="aside-title">{proposal ? 'Review lookup' : 'Review side question'}</h3>
        <button type="button" tabIndex={0} className="icon-button" aria-label="Close side question" onClick={onClose}>
          <X size={16} aria-hidden="true" />
        </button>
      </header>
      <div className="aside-body" tabIndex={0} ref={body} role="region" data-lookup-phase={phase.kind}
        aria-label={proposal ? 'Proposed lookup' : 'Request details'} onScroll={() => setReady(reviewed())}>
        {text ? (
          <>
            <p ref={details}>{summary}</p>
            <SideLiteral ref={literal} primary dir="ltr" label={proposal ? 'Exact lookup and scope' : 'Exact text to send'}
              text={text} current={() => open() && phase === step.current} />
          </>
        ) : <p role="status">{phase.kind === 'preparing' ? 'Preparing the review…' : phase.kind === 'reading'
          ? 'Running the approved lookup…' : 'Waiting for an answer. Stopping may still incur a provider charge.'}</p>}
      </div>
      <footer>
        <button type="button" tabIndex={0} className="button" onClick={() => cancel()}>{text ? 'Edit' : 'Stop'}</button>
        {text && <button type="button" tabIndex={0} className="button button-primary" disabled={!ready}
          key={phase.kind === 'review' ? phase.review.review_id : proposal?.approval_id}
          onClick={confirm} onKeyDown={event => {
            if ((event.key === 'Enter' || event.key === ' ') && (event.repeat || event.nativeEvent.isComposing ||
                event.keyCode === 229 || event.altKey || event.metaKey || event.ctrlKey || event.shiftKey)) event.preventDefault();
          }}>
          {ready ? action : 'Scroll to review'}
        </button>}
      </footer>
    </>
  );
}
