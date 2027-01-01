import { useLayoutEffect, useRef, useState, type KeyboardEvent, type MouseEvent } from 'react';
import { Check, Copy, X } from 'lucide-react';
import {
  askAside, cancelAside, prepareAside, prepareAsideSelection, type AsideKey, type AsidePreview, type AsideThread,
} from '../contract';
import { reviewAtEnd } from '../lib/reviewScroll';
import { watchVisibility, windowVisible } from '../lib/visibility';
import { useButtonCopy } from '../lib/copyAction';
import { selectElementText } from '../lib/fieldEdit';
import { findScale } from '../lib/findDom';
import { useDialogKeyboard } from '../lib/dialogKeyboard';
import {
  asideFailure, questionError, reviewRates, safeAsideAnswer, validAsidePreview, type SideDraft, type SideExchange, type SideQuestion,
} from '../lib/sideQuestion';
import { getContextMenuRequest } from './ContextMenu';
import { SideAnswer } from './SideAnswer';
import { SideHandoff, type DraftView } from './SideHandoff';
import { SideLiteral } from './SideLiteral';
import { SideLookup, type LookupView } from './SideLookup';
import { SidePrompt } from './SidePrompt';
import { SideRequest, startSideRequest, type SideRequestInfo } from './SideRequest';
import { SavedSideQuestions, type SavedView } from './SavedSideQuestions';

type Phase =
  | { kind: 'edit' | 'preparing' | 'asking' }
  | { kind: 'review'; preview: AsidePreview }
  | { kind: 'answer'; text: string; canFollow: boolean; saved?: boolean; info?: SideRequestInfo }
  | { kind: 'failed'; message: string };

interface Props {
  session: SideQuestion;
  current: () => boolean;
  onClose: () => void;
  beginDraft?: () => SideDraft | string;
}

function release(request: string) {
  void cancelAside(request).catch(() => undefined);
}

// A quick reply can replace a primary action with another decision, or
// move the backdrop underneath the pointer. Preserve double-click selection
// in the text while requiring a fresh press for the next action.
function blockRepeatedAction(event: MouseEvent<HTMLDivElement>) {
  if (event.detail > 1 && event.target instanceof Element &&
      (event.target === event.currentTarget || event.target.closest('button, header, footer'))) {
    event.preventDefault();
    event.stopPropagation();
  }
}

/** Keep the question, review and reply in this modal only. The two actions
 * are deliberately separate. No form submission or mount can approve a send. */
export function SideQuestionDialog(props: Props) {
  const { generation, target, tab } = props.session;
  return <QuestionSession key={JSON.stringify([generation, tab, target])} {...props} />;
}

function QuestionSession({ session, current, onClose, beginDraft }: Props) {
  const { target } = session;
  const [question, setQuestion] = useState(session.question);
  const [excerpt, setExcerpt] = useState(session.excerpt);
  const [include, setInclude] = useState(false);
  const [allowLookups, setAllowLookups] = useState(false);
  const [lookup, setLookup] = useState<LookupView | null>(null);
  // Keep live request details separate from every saved or forwarded pair.
  const [past, setPast] = useState<{ pair: SideExchange; info?: SideRequestInfo }[]>([]);
  const history = past.map(entry => entry.pair);
  const [expanded, setExpanded] = useState(false);
  const [phase, setPhase] = useState<Phase>({ kind: 'edit' });
  const [local, setLocal] = useState<SavedView | DraftView | null>(null);
  const savedKey = useRef<AsideKey | null>(null);
  const back = useRef<(() => void) | null>(null);
  const [ready, setReady] = useState(false);
  const [copy, setCopy] = useState<'idle' | 'ok' | 'failed'>('idle');
  const copyAnswer = useButtonCopy(phase);
  const dialog = useRef<HTMLDivElement>(null);
  const body = useRef<HTMLDivElement>(null);
  const literal = useRef<HTMLPreElement>(null);
  const rates = useRef<HTMLParagraphElement>(null);
  const field = useRef<HTMLTextAreaElement>(null);
  const composing = useRef(false);
  const active = useRef<string | null>(null);
  const source = useRef<Extract<AsideThread, { kind: 'follow' }> | null>(null);
  const sent = useRef(false);
  const mounted = useRef(false);
  const error = questionError(question);
  const pending = phase.kind === 'asking' || phase.kind === 'preparing';
  const owns = () => mounted.current && current();
  const expired = 'The selected message changed. Remove the excerpt or select it again.';
  const available = !excerpt || excerpt.current();

  function visible() {
    const panel = dialog.current;
    return panel?.isConnected && !panel.closest('[hidden],[inert],[aria-hidden="true"]') &&
      panel.contains(document.activeElement) && windowVisible() && document.hasFocus() && !getContextMenuRequest();
  }

  function displayed(node: HTMLElement | null, text: string) {
    return !!node && body.current?.contains(node) && node.childNodes.length === 1 &&
      node.firstChild instanceof Text && node.textContent === text &&
      !node.closest('[hidden],[inert],[aria-hidden="true"]') &&
      node.checkVisibility?.({ checkOpacity: true, checkVisibilityCSS: true }) !== false;
  }

  function pressed(event: MouseEvent<HTMLButtonElement>) {
    if (event.defaultPrevented || event.detail > 1 || event.altKey || event.metaKey || event.shiftKey || event.ctrlKey) return false;
    // WebKit does not focus buttons on a pointer click.
    event.currentTarget.focus({ preventScroll: true });
    return true;
  }

  function guardPress(event: KeyboardEvent<HTMLButtonElement>) {
    if ((event.key === 'Enter' || event.key === ' ') && (event.repeat || event.nativeEvent.isComposing ||
        event.keyCode === 229 || event.altKey || event.metaKey || event.ctrlKey || event.shiftKey)) event.preventDefault();
  }

  function revoke() {
    const request = active.current;
    active.current = null;
    sent.current = false;
    if (request) release(request);
  }

  function forget() {
    const previous = source.current;
    savedKey.current = null;
    source.current = null;
    if (previous) release(previous.request_id);
  }

  function dismiss() {
    if (!owns()) return;
    revoke();
    forget();
    onClose();
  }

  function cancel() {
    if (lookup) cancelLookup();
    else if (back.current) back.current();
    else dismiss();
  }

  function cancelLookup(message?: string) {
    if (!owns() || !lookup || active.current !== lookup.request) return;
    revoke();
    setLookup(null);
    setPhase(message ? { kind: 'failed', message } : { kind: 'edit' });
  }

  useDialogKeyboard(dialog, {
    cycleTab: true,
    blocked: () => composing.current || !!getContextMenuRequest(),
    onCancel: cancel,
  });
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
    return reviewAtEnd(body.current);
  }

  // A selection is granted for one foreground review only. Keeping the
  // question editable does not carry the receipt over to a later request.
  useLayoutEffect(() => {
    if (!excerpt) return;
    const invalidate = () => {
      if (!active.current || !owns()) return;
      const message = !excerpt.current() ? expired : sent.current
        ? 'Review interrupted. A provider charge may still apply.' : 'Review interrupted. Check the request again.';
      revoke();
      setPhase({ kind: 'failed', message });
    };
    if (!available) invalidate();
    const stop = watchVisibility(invalidate);
    window.addEventListener('blur', invalidate);
    return () => { stop(); window.removeEventListener('blur', invalidate); };
  }, [excerpt, available]);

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
  }, [phase, local]);

  // Cmd/Ctrl+A belongs to a single reply, including when its table has
  // keyboard focus. Leave editable fields, controls and request reviews alone.
  function readAnswer(event: KeyboardEvent<HTMLDivElement>) {
    const node = event.currentTarget;
    const target = event.target;
    if (!(target instanceof HTMLElement) || target !== document.activeElement ||
        event.defaultPrevented || event.nativeEvent.isComposing || event.keyCode === 229 ||
        event.altKey || event.shiftKey || event.getModifierState('AltGraph') || composing.current) return;
    const region = target === node && phase.kind === 'answer'
      ? node.querySelector<HTMLElement>('[data-side-answer]')
      : target.closest<HTMLElement>('[data-side-answer]');
    if (!region) return;
    if (event.metaKey !== event.ctrlKey && event.key.toLowerCase() === 'a') {
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat && owns() && visible() && !region.closest('[hidden],[inert],[aria-hidden="true"]')) {
        selectElementText(region, 'text');
      }
      return;
    }

    // WebKit does not consistently scroll a focused, nested reading
    // region. Tables handle their own horizontal navigation first.
    if (event.metaKey || event.ctrlKey || !owns() || !visible() ||
        document.getSelection()?.isCollapsed === false || node.scrollHeight <= node.clientHeight) return;
    const page = Math.max(1, node.clientHeight - 32);
    let top = node.scrollTop;
    switch (event.key) {
      case 'Home': top = 0; break;
      case 'End': top = node.scrollHeight; break;
      case 'ArrowUp': top -= 40; break;
      case 'ArrowDown': top += 40; break;
      case 'PageUp': top -= page; break;
      case 'PageDown': top += page; break;
      default: return;
    }
    event.preventDefault();
    event.stopPropagation();
    node.scrollTop = top;
  }

  function editQuestion(independent: boolean) {
    if (!owns() || pending || composing.current) return;
    revoke();
    setAllowLookups(false);
    if (independent) {
      forget();
      setPast([]);
      setInclude(false);
    }
    setExpanded(false);
    setPhase({ kind: 'edit' });
  }

  function followUp() {
    if (!owns() || phase.kind !== 'answer' || !phase.canFollow || !source.current) return;
    setPast([...past, { pair: { question, answer: phase.text }, info: phase.info }].slice(-6));
    setQuestion('');
    setAllowLookups(false);
    setInclude(false);
    setExpanded(false);
    setPhase({ kind: 'edit' });
  }

  async function review(event: MouseEvent<HTMLButtonElement>) {
    if (!owns() || active.current || !question.trim() || error || composing.current || getContextMenuRequest()) return;
    if (excerpt && (!pressed(event) || !visible() || !excerpt.current() ||
        include || allowLookups || source.current || history.length)) return;
    setCopy('idle');
    setReady(false);
    setExpanded(false);
    setAllowLookups(false);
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
      setPast([]);
      setInclude(false);
    }
    const thread: AsideThread | null = previous.length ? source.current : { kind: 'new' };
    if (!thread) return;
    const excerpts = !retry && include;
    const request = crypto.randomUUID();
    active.current = request;
    setPhase({ kind: 'preparing' });
    if (phase.kind === 'edit' && allowLookups) {
      setLookup({ request, thread, question, include: excerpts, history: previous });
      return;
    }
    try {
      const preview = excerpt
        ? await prepareAsideSelection(request, target, question, excerpt.value)
        : await prepareAside(request, target, question, excerpts, thread);
      if (!owns() || request !== active.current) {
        release(request);
        return;
      }
      if (!validAsidePreview(preview, target, question, excerpts, previous, excerpt?.value) ||
          (excerpt && (!visible() || !excerpt.current() || preview.review_id.toLowerCase() === request.toLowerCase()))) {
        throw new Error();
      }
      setPhase({ kind: 'review', preview });
    } catch (reason) {
      if (!owns() || request !== active.current) return;
      revoke();
      setPhase({ kind: 'failed', message: asideFailure(reason, false) });
    }
  }

  async function ask(event: MouseEvent<HTMLButtonElement>) {
    const request = active.current;
    if (!request || sent.current || !owns() || phase.kind !== 'review' || !ready) return;
    if (!excerpt && !readToEnd()) {
      setReady(false);
      return;
    }
    if (excerpt) {
      if (!pressed(event)) return;
      if (!excerpt.current() || !visible() || !readToEnd() || !displayed(literal.current, phase.preview.body) ||
          !displayed(rates.current, reviewRates(phase.preview)) ||
          !validAsidePreview(phase.preview, target, question, false, [], excerpt.value)) {
        revoke();
        setPhase({ kind: 'failed', message: 'This selection review is no longer current. Review the request again.' });
        return;
      }
    }
    sent.current = true;
    setPhase({ kind: 'asking' });
    try {
      const finish = startSideRequest(phase.preview);
      const answer = await askAside(request, phase.preview.review_id);
      const info = finish();
      if (!owns() || request !== active.current) {
        release(request);
        return;
      }
      if (!safeAsideAnswer(answer) || (excerpt && (!visible() || !excerpt.current()))) throw new Error();
      active.current = null;
      sent.current = false;
      setExcerpt(undefined);
      const canFollow = phase.preview.exchanges !== undefined;
      source.current = canFollow
        ? { kind: 'follow', request_id: request, review_id: phase.preview.review_id }
        : null;
      setExpanded(false);
      setPhase({ kind: 'answer', text: answer, canFollow, info });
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
  const clean = phase.kind === 'answer' && phase.saved;
  const canBrowse = hasHistory && !pending && !preview;
  const returnLabel = answer ? 'Jump to latest answer' : phase.kind === 'edit' ? 'Back to question' : 'Back to message';

  function browse(event: MouseEvent<HTMLButtonElement>) {
    return canBrowse && owns() && !composing.current && !active.current && !getContextMenuRequest() &&
      dialog.current?.contains(event.currentTarget) && pressed(event) && visible();
  }

  function toggleHistory(event: MouseEvent<HTMLButtonElement>) {
    const node = body.current;
    if (!node || !browse(event)) return;
    const list = node.querySelector('#aside-previous');
    if (expanded && list && list.getBoundingClientRect().top < node.getBoundingClientRect().bottom) {
      node.scrollTop = 0;
    }
    setExpanded(!expanded);
  }

  function jump(event: MouseEvent<HTMLButtonElement>, index?: number) {
    const node = body.current;
    if (!node || !expanded || !browse(event)) return;
    const destination = index !== undefined
      ? node.querySelector<HTMLElement>(`#aside-previous > li:nth-child(${index + 1}) [data-side-answer]`)
      : answer ? node.querySelector<HTMLElement>(':scope > .side-answer [data-side-answer]') : field.current ?? node;
    if (!destination || destination.closest('[hidden],[inert],[aria-hidden="true"]')) return;

    // Don't carry a selection from the previous answer into a new one.
    const selection = document.getSelection();
    if (selection && node.contains(selection.anchorNode) && node.contains(selection.focusNode)) selection.removeAllRanges();
    destination.focus({ preventScroll: true });
    if (document.activeElement !== destination) return;
    if (destination === node || destination === field.current) {
      node.scrollTop = 0;
      return;
    }
    // Keep a short question visible above its answer, even at fractional
    // zoom. A very long question must not push the answer off screen.
    const bounds = node.getBoundingClientRect();
    const scale = findScale(node, bounds);
    const start = destination.getBoundingClientRect().top;
    const prompt = destination.parentElement?.previousElementSibling;
    const lead = prompt?.matches('.aside-prompt-row') ? (start - prompt.getBoundingClientRect().top) / scale : 0;
    node.scrollTop += (start - bounds.top) / scale - Math.min(lead, node.clientHeight / 3) - 8;
  }

  function showLocal(draft = false) {
    if (!owns() || active.current || local || composing.current || getContextMenuRequest()) return;
    if (!draft && phase.kind === 'edit' && !source.current && !history.length) {
      setLocal({ kind: 'saved', discardDraft: !!question || include || allowLookups });
    } else if (phase.kind === 'answer' && source.current && phase.canFollow) {
      const review = { source: source.current, previous: savedKey.current,
        pairs: [...history, { question, answer: phase.text }].slice(-6), trimmed: history.length === 6 };
      if (draft && beginDraft) setLocal({ ...review, kind: 'handoff', draft: beginDraft(), saved: !!phase.saved });
      else if (!draft && !phase.saved) setLocal({ ...review, kind: 'save-review' });
    }
  }

  if (lookup) {
    const currentLookup = () => owns() && active.current === lookup.request &&
      (lookup.thread.kind === 'new' || lookup.thread === source.current);
    return (
      <div className="modal-backdrop" onMouseDownCapture={blockRepeatedAction} onClickCapture={blockRepeatedAction}>
        <div role="dialog" aria-modal="true" aria-labelledby="aside-title" ref={dialog}
          className="panel confirm-dialog side-question" data-aside="lookup">
          <SideLookup view={lookup} target={target} current={currentLookup} onClose={dismiss}
            onBack={cancelLookup} onAnswer={(text, review_id, info) => {
              if (!currentLookup()) return;
              active.current = null;
              source.current = { kind: 'follow', request_id: lookup.request, review_id };
              setExpanded(false);
              setLookup(null);
              setPhase({ kind: 'answer', text, canFollow: true, info });
            }} />
        </div>
      </div>
    );
  }
  if (local) {
    const currentView = () => owns() && !active.current && (local.kind === 'saved'
      ? !source.current : source.current === local.source && savedKey.current === local.previous);
    return (
      <div className="modal-backdrop" onMouseDown={event => { if (event.target === event.currentTarget) cancel(); }}>
        <div role="dialog" aria-modal="true" aria-labelledby="aside-title" ref={dialog}
          className="panel confirm-dialog side-question" data-aside={local.kind}>
          {local.kind === 'handoff' ?
            <SideHandoff view={local} target={target} current={currentView} back={back}
              onClose={dismiss} onBack={() => setLocal(null)} /> :
          <SavedSideQuestions view={local} target={target} current={currentView} back={back}
            onClose={dismiss} onBack={() => setLocal(null)}
            onSave={key => {
              if (!currentView() || phase.kind !== 'answer') return;
              savedKey.current = key;
              setPhase({ ...phase, saved: true });
              setLocal(null);
            }}
            onOpen={(reply, receipt) => {
              if (!currentView()) { release(receipt.request_id); return; }
              const last = reply.exchanges[reply.exchanges.length - 1];
              source.current = receipt;
              savedKey.current = reply.key;
              setPast(reply.exchanges.slice(0, -1).map(pair => ({ pair })));
              setQuestion(last.question);
              setInclude(false);
              setAllowLookups(false);
              setExpanded(true);
              setCopy('idle');
              setPhase({ kind: 'answer', text: last.answer, canFollow: true, saved: true });
              setLocal(null);
            }} />}
        </div>
      </div>
    );
  }
  return (
    <div className="modal-backdrop" onMouseDownCapture={blockRepeatedAction} onClickCapture={blockRepeatedAction}
      onMouseDown={event => { if (event.target === event.currentTarget && !pending) dismiss(); }}>
      <div role="dialog" aria-modal="true" aria-labelledby="aside-title"
        ref={dialog} className="panel confirm-dialog side-question" data-aside={phase.kind}
        data-aside-selection={excerpt?.value.role}>
        <header>
          <h3 id="aside-title">{preview ? 'Review side question' :
            hasHistory && !answer ? 'Follow up' : 'Side question'}</h3>
          {phase.kind === 'edit' && !hasHistory && !excerpt &&
            <button type="button" tabIndex={0} className="button" onClick={() => showLocal()}>Saved</button>}
          {canFollow && !clean && <button type="button" tabIndex={0} className="button" onClick={() => showLocal()}>
            {savedKey.current ? 'Review update' : 'Review save'}
          </button>}
          {answer && <button type="button" tabIndex={0} className="button" onClick={() => {
            if (!owns()) return;
            editQuestion(true);
            setQuestion('');
          }}>New question</button>}
          <button type="button" tabIndex={0} className="icon-button" onClick={dismiss} aria-label="Close side question">
            <X size={16} aria-hidden="true" />
          </button>
        </header>
        {canBrowse && (
          <nav className="aside-navigation" aria-label="Side answers">
            <button type="button" tabIndex={0} className="button" aria-expanded={expanded}
              aria-controls="aside-previous" onKeyDown={guardPress}
              onClick={toggleHistory}>
              {expanded ? 'Hide' : 'Show'} previous exchanges ({history.length})
            </button>
            {expanded && (
              <div className="aside-jumps">
                Jump to
                {history.map((_, index) => (
                  <button type="button" tabIndex={0} key={index} className="button"
                    aria-label={`Jump to previous answer ${index + 1}`} onKeyDown={guardPress}
                    onClick={event => jump(event, index)}>{index + 1}</button>
                ))}
                <button type="button" tabIndex={0} className="button" aria-label={returnLabel}
                  onKeyDown={guardPress} onClick={event => jump(event)}>
                  {answer ? 'Latest' : phase.kind === 'edit' ? 'Question' : 'Message'}
                </button>
              </div>
            )}
          </nav>
        )}
        <div className="aside-body" ref={body} tabIndex={phase.kind === 'edit' ? -1 : 0}
          aria-label={answer ? 'Answer' : preview ? 'Request details' : 'Side question details'}
          role="region" onKeyDown={readAnswer} onScroll={() => {
            if (preview) setReady(readToEnd());
          }}>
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
              {excerpt ? (
                <p id="aside-privacy">Only this question and the selected text go to the model.
                  The excerpt stays out of saved questions and follow-ups. The answer may repeat it.</p>
              ) : <>
                <label className="aside-context">
                  <input type="checkbox" checked={include} onChange={(event) => setInclude(event.target.checked)} />
                  Include recent chat excerpts
                </label>
                <label className="aside-context">
                  <input type="checkbox" data-aside-lookups checked={allowLookups} aria-describedby="aside-privacy"
                    onChange={event => setAllowLookups(event.target.checked)} />
                  Let the model suggest read-only lookups
                </label>
                <p id="aside-privacy">{allowLookups ? 'For this question only, review up to three workspace or web lookups. ' +
                  'You approve each read and each model request separately. Each model request may incur a charge.' :
                  'You’ll review the exact text before sending. No tools or attachments are used.'} This conversation stays
                  out of chat history. Closing discards unsaved exchanges.</p>
              </>}
              {hasHistory && <p>Follow-ups use recent questions and answers from this window.
                You can continue for 15 minutes after each answer.</p>}
            </>
          )}
          {excerpt && !pending && !preview && (
            <>
              <div className="aside-selection-heading">
                <strong>{excerpt.value.role === 'user' ? 'From your message' : 'From the assistant reply'}</strong>
                <button type="button" tabIndex={0} className="button" onClick={() => {
                  if (!owns() || active.current || composing.current) return;
                  setExcerpt(undefined);
                  setPhase({ kind: 'edit' });
                }}>Remove excerpt</button>
              </div>
              {available ? <SideLiteral dir="ltr" label="Selected chat excerpt" text={excerpt.value.text}
                current={() => owns() && !active.current && excerpt.current()} /> :
                phase.kind === 'edit' && <p className="aside-error" role="alert">{expired}</p>}
            </>
          )}
          {preview && (
            <>
              <strong>{preview.provider} · {preview.model}</strong>
              <p>Standard request · up to {preview.output_limit.toLocaleString()} output tokens</p>
              <p ref={rates}>{reviewRates(preview)}</p>
              {hasHistory && <p>Includes {preview.exchanges} of {history.length} recent side
                {history.length === 1 ? ' exchange' : ' exchanges'}.</p>}
              <p>{excerpt ? (excerpt.value.role === 'user' ? 'Selected text from your message' : 'Selected text from the assistant reply')
                : preview.excerpts ? preview.excerpts + (preview.excerpts === 1 ? ' chat excerpt' : ' chat excerpts')
                : hasHistory ? 'No main chat excerpts' : include ? 'No eligible excerpts. Only your question will be sent.' : 'Question only'}</p>
              <SideLiteral ref={literal} primary dir={excerpt ? 'ltr' : undefined} label="Exact text to send"
                text={preview.body} current={() => owns() && !!active.current && !sent.current && (!excerpt || excerpt.current())} />
            </>
          )}
          {pending && <p role="status">{phase.kind === 'preparing' ? 'Preparing the review…' :
            'Waiting for an answer. Stopping may still incur a provider charge.'}</p>}
          {phase.kind === 'failed' && <p role="alert" className="aside-error">{phase.message}</p>}
          {answer && (
            <>
              {canFollow && beginDraft && <button type="button" tabIndex={0} className="button" onClick={() => showLocal(true)}>
                Review chat draft
              </button>}
              {clean && <p role="status">Saved on this device with this chat.</p>}
              <SidePrompt text={question} current={owns} />
              <SideAnswer text={answer} current={owns} primary />
              {phase.kind === 'answer' && phase.info && <SideRequest info={phase.info} current={owns} />}
              {copy === 'failed' && <p role="alert" className="aside-error">Couldn’t copy. Select the answer to copy it manually.</p>}
            </>
          )}
          {canBrowse && (
            <div className="aside-transcript">
              <ol id="aside-previous" hidden={!expanded}>
                {expanded && past.map(({ pair, info }, index) => (
                  <li key={index}>
                    <SidePrompt text={pair.question} current={owns} label={`Previous question ${index + 1}`} />
                    <SideAnswer text={pair.answer} current={owns} label={`Previous answer ${index + 1}`} />
                    {info && <SideRequest info={info} current={owns} />}
                  </li>
                ))}
              </ol>
            </div>
          )}
        </div>
        <footer>
          {hasHistory && (phase.kind === 'edit' || phase.kind === 'failed') &&
            <button type="button" tabIndex={0} className="button" onClick={() => editQuestion(true)}>Forget previous</button>}
          {phase.kind === 'edit' ? (
            <button type="button" tabIndex={0} className="button button-primary" disabled={!available || !question.trim() || !!error}
              onClick={review} onKeyDown={excerpt ? guardPress : undefined}>Review request</button>
          ) : pending ? (
            <button type="button" tabIndex={0} className="button" onClick={dismiss}>{phase.kind === 'asking' ? 'Stop' : 'Cancel'}</button>
          ) : (
            <>
              <button type="button" tabIndex={0} className="button" onClick={() => editQuestion(!!answer)}
                title={answer ? 'Edit as a separate question' : undefined}>Edit</button>
              {preview ? (
                <button type="button" tabIndex={0} className="button button-primary" disabled={!ready || !available} onClick={ask}
                  onKeyDown={excerpt ? guardPress : undefined}>
                  {ready ? 'Ask once' : 'Scroll to review'}
                </button>
              ) : (
                <button type="button" tabIndex={0} className="button" onClick={review} disabled={!available} onKeyDown={excerpt ? guardPress : undefined}
                  title={answer ? 'Review as a separate question' : 'Review the request again'}>Retry</button>
              )}
              {answer && <button type="button" tabIndex={0} className="button" title="Copy the latest answer as original text"
                onClick={event => {
                  if (!owns()) return;
                  const receipt = source.current;
                  setCopy('idle');
                  void copyAnswer(event.currentTarget, answer,
                    () => owns() && receipt === source.current && !getContextMenuRequest(),
                    ok => setCopy(ok ? 'ok' : 'failed'));
                }}>
                {copy === 'ok' ? <Check size={14} aria-hidden="true" /> : <Copy size={14} aria-hidden="true" />}
                {copy === 'ok' ? 'Copied' : 'Copy answer'}
              </button>}
              {canFollow && <button type="button" tabIndex={0} className="button button-primary" onClick={followUp}>Follow up</button>}
            </>
          )}
        </footer>
      </div>
    </div>
  );
}
