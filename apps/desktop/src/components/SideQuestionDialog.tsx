import { useLayoutEffect, useRef, useState } from 'react';
import { Check, Copy, X } from 'lucide-react';
import { askAside, cancelAside, prepareAside, type AsidePreview, type AsideThread } from '../contract';
import { copyToClipboard } from '../lib/clipboard';
import { useDialogKeyboard } from '../lib/dialogKeyboard';
import {
  asideFailure, questionError, reviewRates, safeAsideAnswer, validAsidePreview, type SideExchange, type SideQuestion,
} from '../lib/sideQuestion';
import { getContextMenuRequest } from './ContextMenu';

type Phase =
  | { kind: 'edit' | 'preparing' | 'asking' }
  | { kind: 'review'; preview: AsidePreview }
  | { kind: 'answer'; text: string; canFollow: boolean }
  | { kind: 'failed'; message: string };

interface Props {
  session: SideQuestion;
  current: () => boolean;
  onClose: () => void;
}

function release(request: string) {
  void cancelAside(request).catch(() => undefined);
}

/** Keep the question, review and reply in this modal only. The two actions
 * are deliberately separate. No form submission or mount can approve a send. */
export function SideQuestionDialog({ session, current, onClose }: Props) {
  const { target } = session;
  const [question, setQuestion] = useState(session.question);
  const [include, setInclude] = useState(false);
  const [history, setHistory] = useState<SideExchange[]>([]);
  const [expanded, setExpanded] = useState(false);
  const [phase, setPhase] = useState<Phase>({ kind: 'edit' });
  const [ready, setReady] = useState(false);
  const [copy, setCopy] = useState<'idle' | 'ok' | 'failed'>('idle');
  const dialog = useRef<HTMLDivElement>(null);
  const body = useRef<HTMLDivElement>(null);
  const field = useRef<HTMLTextAreaElement>(null);
  const composing = useRef(false);
  const active = useRef<string | null>(null);
  const source = useRef<Extract<AsideThread, { kind: 'follow' }> | null>(null);
  const sent = useRef(false);
  const mounted = useRef(false);
  const error = questionError(question);
  const pending = phase.kind === 'asking' || phase.kind === 'preparing';
  const owns = () => mounted.current && current();

  function revoke() {
    const request = active.current;
    active.current = null;
    sent.current = false;
    if (request) release(request);
  }

  function forget() {
    const previous = source.current;
    source.current = null;
    if (previous) release(previous.request_id);
  }

  function dismiss() {
    if (!owns()) return;
    revoke();
    forget();
    onClose();
  }

  useDialogKeyboard(dialog, { blocked: () => composing.current || !!getContextMenuRequest(), onCancel: dismiss });
  useLayoutEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      revoke();
      forget();
    };
  }, []);

  // Long reviews need a complete pass through the scrollable body. Keep
  // the cost and action accessible at small heights and high zoom.
  function readToEnd() {
    const node = body.current;
    return !!node && node.scrollTop + node.clientHeight >= node.scrollHeight - 1;
  }

  useLayoutEffect(() => {
    const node = body.current;
    if (!node) return;
    composing.current = false;
    node.scrollTop = 0;
    if (phase.kind === 'edit') field.current?.focus({ preventScroll: true });
    else node.focus({ preventScroll: true });
    if (phase.kind !== 'review') return;
    const measure = () => setReady(readToEnd());
    measure();
    if (typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(measure);
    observer.observe(node);
    return () => observer.disconnect();
  }, [phase]);

  function editQuestion(independent: boolean) {
    if (!owns() || pending || composing.current) return;
    revoke();
    if (independent) {
      forget();
      setHistory([]);
      setInclude(false);
    }
    setExpanded(false);
    setPhase({ kind: 'edit' });
  }

  function followUp() {
    if (!owns() || phase.kind !== 'answer' || !phase.canFollow || !source.current) return;
    setHistory([...history, { question, answer: phase.text }].slice(-6));
    setQuestion('');
    setInclude(false);
    setExpanded(false);
    setPhase({ kind: 'edit' });
  }

  async function review() {
    if (!owns() || active.current || !question.trim() || error || composing.current) return;
    setCopy('idle');
    setReady(false);
    if (typeof globalThis.crypto?.randomUUID !== 'function') {
      setPhase({ kind: 'failed', message: 'A secure review could not be created.' });
      return;
    }
    // Retrying a completed answer starts a separate request. Editing a
    // pending review retains the last successful answer for follow-up.
    const retry = phase.kind === 'answer';
    const previous = retry ? [] : history;
    if (retry) {
      forget();
      setHistory([]);
      setInclude(false);
    }
    const thread: AsideThread | null = previous.length ? source.current : { kind: 'new' };
    if (!thread) return;
    const excerpts = !retry && include;
    const request = crypto.randomUUID();
    active.current = request;
    setPhase({ kind: 'preparing' });
    try {
      const preview = await prepareAside(request, target, question, excerpts, thread);
      if (!owns() || request !== active.current) {
        release(request);
        return;
      }
      if (!validAsidePreview(preview, target, question, excerpts, previous)) throw new Error();
      setPhase({ kind: 'review', preview });
    } catch (reason) {
      if (!owns() || request !== active.current) return;
      revoke();
      setPhase({ kind: 'failed', message: asideFailure(reason, false) });
    }
  }

  async function ask() {
    const request = active.current;
    if (!request || sent.current || !owns() || phase.kind !== 'review' || !ready) return;
    sent.current = true;
    setPhase({ kind: 'asking' });
    try {
      const answer = await askAside(request, phase.preview.review_id);
      if (!owns() || request !== active.current) {
        release(request);
        return;
      }
      if (!safeAsideAnswer(answer)) throw new Error();
      active.current = null;
      sent.current = false;
      const canFollow = phase.preview.exchanges !== undefined;
      source.current = canFollow
        ? { kind: 'follow', request_id: request, review_id: phase.preview.review_id }
        : null;
      setExpanded(false);
      setPhase({ kind: 'answer', text: answer, canFollow });
    } catch (reason) {
      if (!owns() || request !== active.current) return;
      revoke();
      setPhase({ kind: 'failed', message: asideFailure(reason, true) });
    }
  }

  const answer = phase.kind === 'answer' ? phase.text : null;
  const canFollow = phase.kind === 'answer' && phase.canFollow;
  const hasHistory = history.length > 0;
  const preview = phase.kind === 'review' ? phase.preview : null;
  return (
    <div className="modal-backdrop" onMouseDown={(event) => {
      if (event.target === event.currentTarget && !pending) dismiss();
    }}>
      <div role="dialog" aria-modal="true" aria-labelledby="aside-title"
        ref={dialog} className="panel confirm-dialog side-question" data-aside={phase.kind}>
        <header>
          <h3 id="aside-title">{preview ? 'Review side question' :
            hasHistory && !answer ? 'Follow up' : 'Side question'}</h3>
          <button type="button" className="icon-button" onClick={dismiss} aria-label="Close side question">
            <X size={16} aria-hidden="true" />
          </button>
        </header>
        <div className="aside-body" ref={body} tabIndex={phase.kind === 'edit' ? -1 : 0}
          aria-label={answer ? 'Answer' : preview ? 'Request details' : 'Side question details'}
          role="region" onScroll={() => { if (preview && readToEnd()) setReady(true); }}>
          {phase.kind === 'edit' && (
            <>
              <label htmlFor="aside-question">Ask {target.chat.model}</label>
              <textarea id="aside-question" ref={field} rows={4} className="text-input"
                value={question} spellCheck={false} autoCorrect="off" autoComplete="off" autoCapitalize="none"
                placeholder={hasHistory ? 'Ask a follow-up…' : 'What would you like to know?'}
                aria-describedby="aside-privacy" aria-invalid={!!error}
                onCompositionStart={() => { composing.current = true; }}
                onCompositionEnd={() => { composing.current = false; }}
                onChange={(event) => setQuestion(event.target.value)} />
              {error && <p className="aside-error" role="alert">{error}</p>}
              <label className="aside-context">
                <input type="checkbox" checked={include} onChange={(event) => setInclude(event.target.checked)} />
                Include recent chat excerpts
              </label>
              <p id="aside-privacy">You’ll review the exact text before sending. This conversation stays out of
                chat history. No tools or attachments are used.</p>
              {hasHistory && <p>Follow-ups use recent questions and answers from this window.
                You can continue for 15 minutes after each answer.</p>}
            </>
          )}
          {preview && (
            <>
              <strong>{preview.provider} · {preview.model}</strong>
              <p>Standard request · up to {preview.output_limit.toLocaleString()} output tokens</p>
              <p>{reviewRates(preview)}</p>
              {hasHistory && <p>Includes {preview.exchanges} of {history.length} recent side
                {history.length === 1 ? ' exchange' : ' exchanges'}.</p>}
              <p>{preview.excerpts ? preview.excerpts + (preview.excerpts === 1 ? ' chat excerpt' : ' chat excerpts')
                : hasHistory ? 'No main chat excerpts' : include ? 'No eligible excerpts. Only your question will be sent.' : 'Question only'}</p>
              <pre aria-label="Exact text to send">{preview.body}</pre>
            </>
          )}
          {pending && <p role="status">{phase.kind === 'preparing' ? 'Preparing the review…' :
            'Waiting for an answer. Stopping may still incur a provider charge.'}</p>}
          {phase.kind === 'failed' && <p role="alert" className="aside-error">{phase.message}</p>}
          {answer && (
            <>
              <p className="aside-prompt">{question}</p>
              <pre aria-label="Side answer">{answer}</pre>
              {copy === 'failed' && <p role="alert" className="aside-error">Couldn’t copy. Select the answer to copy it manually.</p>}
            </>
          )}
          {hasHistory && !pending && !preview && (
            <div className="aside-transcript">
              <button type="button" className="button" aria-expanded={expanded}
                aria-controls="aside-previous" onClick={() => setExpanded(!expanded)}>
                {expanded ? 'Hide' : 'Show'} previous exchanges ({history.length})
              </button>
              <ol id="aside-previous" hidden={!expanded}>
                {expanded && history.map((pair, index) => (
                  <li key={index}>
                    <p className="aside-prompt">{pair.question}</p>
                    <pre>{pair.answer}</pre>
                  </li>
                ))}
              </ol>
            </div>
          )}
        </div>
        <footer>
          {hasHistory && (phase.kind === 'edit' || phase.kind === 'failed') &&
            <button type="button" className="button" onClick={() => editQuestion(true)}>Forget previous</button>}
          {phase.kind === 'edit' ? (
            <button type="button" className="button button-primary" disabled={!question.trim() || !!error} onClick={review}>Review request</button>
          ) : pending ? (
            <button type="button" className="button" onClick={dismiss}>{phase.kind === 'asking' ? 'Stop' : 'Cancel'}</button>
          ) : (
            <>
              <button type="button" className="button" onClick={() => editQuestion(!!answer)}
                title={answer ? 'Edit as a separate question' : undefined}>Edit</button>
              {preview ? (
                <button type="button" className="button button-primary" disabled={!ready} onClick={ask}>
                  {ready ? 'Ask once' : 'Scroll to review'}
                </button>
              ) : (
                <button type="button" className="button" onClick={review}
                  title={answer ? 'Review as a separate question' : 'Review the request again'}>Retry</button>
              )}
              {answer && <button type="button" className="button" onClick={async () => {
                if (!owns()) return;
                const receipt = source.current;
                const ok = await copyToClipboard(answer);
                if (owns() && receipt === source.current) setCopy(ok ? 'ok' : 'failed');
              }}>
                {copy === 'ok' ? <Check size={14} aria-hidden="true" /> : <Copy size={14} aria-hidden="true" />}
                {copy === 'ok' ? 'Copied' : 'Copy answer'}
              </button>}
              {canFollow && <button type="button" className="button button-primary" onClick={followUp}>Follow up</button>}
            </>
          )}
        </footer>
      </div>
    </div>
  );
}
