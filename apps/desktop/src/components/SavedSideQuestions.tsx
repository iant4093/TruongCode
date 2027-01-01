import { useImperativeHandle, useLayoutEffect, useRef, useState, type Ref } from 'react';
import { Trash2, X } from 'lucide-react';
import {
  cancelAside, deleteAsideThread, listAsideThreads, openAsideThread, saveAsideThread,
  type AsideKey, type AsideSummary, type AsideTarget, type AsideThread, type SavedAside,
} from '../contract';
import { savedRevision, validAsideList, validSavedAside, type SideExchange } from '../lib/sideQuestion';
import { SideLiteral } from './SideLiteral';
import { SidePrompt } from './SidePrompt';
import { getContextMenuRequest } from './ContextMenu';

type Receipt = Extract<AsideThread, { kind: 'follow' }>;
export type SavedView =
  | { kind: 'saved'; discardDraft: boolean }
  | { kind: 'save-review'; source: Receipt; previous: AsideKey | null; pairs: SideExchange[]; trimmed: boolean };

interface Props {
  view: SavedView;
  target: AsideTarget;
  current: () => boolean;
  back: Ref<() => void>;
  onBack: () => void;
  onClose: () => void;
  onSave: (key: AsideKey) => void;
  onOpen: (reply: SavedAside, source: Receipt) => void;
}

type Review = { action: 'open' | 'delete'; row: AsideSummary };
type Work = { kind: 'listing' | 'saving' | 'deleting' } | { kind: 'opening'; request: string };

function release(request: string) {
  void cancelAside(request).catch(() => undefined);
}

function details(row: AsideSummary) {
  return row.count + (row.count === 1 ? ' exchange' : ' exchanges') + ' · ' + new Date(row.updated_at).toLocaleString();
}

/** A local subview of the same dialog. A list response is never an open
 * request, and an opened conversation is never permission to send it. */
export function SavedSideQuestions({ view, target, current, back, onBack, onClose, onSave, onOpen }: Props) {
  const save = view.kind === 'save-review' ? view : null;
  const [rows, setRows] = useState<AsideSummary[]>([]);
  const [review, renderReview] = useState<Review | null>(null);
  const selected = useRef<Review | null>(null);
  const [message, setMessage] = useState('');
  const [ready, setReady] = useState(false);
  const [busy, setBusy] = useState<Work['kind'] | null>(null);
  const body = useRef<HTMLDivElement>(null);
  const index = useRef(0);
  const live = useRef(false);
  const work = useRef<Work | null>(null);
  const owns = () => live.current && current() && selected.current === review;
  function setReview(next: Review | null) {
    selected.current = next;
    renderReview(next);
  }

  const writing = busy === 'saving' || busy === 'deleting';

  function start(job: Work) {
    if (!owns() || work.current || getContextMenuRequest()) return false;
    work.current = job;
    setBusy(job.kind);
    setMessage('');
    return true;
  }

  function finish(job: Work) {
    if (!owns() || work.current !== job) return false;
    work.current = null;
    setBusy(null);
    return true;
  }

  function leave() {
    if (!owns()) return;
    const job = work.current;
    if (job?.kind === 'saving' || job?.kind === 'deleting') return;
    if (job?.kind === 'opening') {
      finish(job);
      release(job.request);
      setReview(null);
    } else if (review) {
      setReview(null);
      setMessage('');
    } else {
      live.current = false;
      onBack();
    }
  }
  useImperativeHandle(back, () => leave);

  async function list() {
    const job = { kind: 'listing' } as const;
    if (!start(job)) return;
    setRows([]);
    try {
      const value = await listAsideThreads(target);
      if (!validAsideList(value)) throw new Error();
      if (finish(job)) setRows(value);
    } catch {
      if (finish(job)) setMessage('Couldn’t load saved questions for this chat. Try refreshing.');
    }
  }

  async function open(row: AsideSummary) {
    if (!rows.includes(row) || !row.count || !owns()) return;
    if (typeof globalThis.crypto?.randomUUID !== 'function') {
      setMessage('Couldn’t create a local review for this conversation.');
      return;
    }
    const job = { kind: 'opening', request: crypto.randomUUID() } as const;
    if (!start(job)) return;
    try {
      const reply = await openAsideThread(job.request, target, row.key);
      if (!validSavedAside(reply, target, row)) throw new Error();
      if (!finish(job)) {
        release(job.request);
        return;
      }
      onOpen(reply, { kind: 'follow', request_id: job.request, review_id: reply.review_id });
    } catch {
      release(job.request);
      if (!finish(job)) return;
      setReview(null);
      setMessage('Couldn’t open that copy. Refresh the list and check that it’s still available.');
    }
  }

  async function remove(row: AsideSummary) {
    if (review?.action !== 'delete' || review.row !== row || !rows.includes(row)) return;
    const job = { kind: 'deleting' } as const;
    if (!start(job)) return;
    try {
      const reply = await deleteAsideThread(target, row.key);
      if (reply != null) throw new Error();
      if (!finish(job)) return;
      setRows(rows.filter(item => item !== row));
      setReview(null);
    } catch {
      if (!finish(job)) return;
      setReview(null);
      setMessage('Couldn’t delete that copy. Refresh the list before trying again.');
    }
  }

  function atEnd() {
    const node = body.current;
    return !!node && node.scrollTop + node.clientHeight >= node.scrollHeight - 1;
  }

  async function keep() {
    if (!save || !ready || !atEnd()) return;
    const job = { kind: 'saving' } as const;
    if (!start(job)) return;
    try {
      const key = await saveAsideThread(target, save.source, save.previous);
      if (!savedRevision(key, save.previous)) throw new Error();
      if (finish(job)) onSave(key);
    } catch (error) {
      if (!finish(job)) return;
      setMessage(error === 'This chat already has 20 saved conversations. Delete one to save another.' ||
        error === 'This side conversation contains sensitive or unsupported text. It stays in this dialog.'
        ? error : 'Couldn’t confirm the save. Check the saved copy before trying again.');
    }
  }

  function choose(action: Review['action'], row: AsideSummary) {
    if (!owns() || work.current || review || !rows.includes(row) || getContextMenuRequest()) return;
    index.current = rows.indexOf(row);
    setMessage('');
    if (action === 'open' && view.kind === 'saved' && !view.discardDraft) void open(row);
    else setReview({ action, row });
  }

  useLayoutEffect(() => {
    live.current = true;
    if (!save) void list();
    return () => {
      live.current = false;
      const job = work.current;
      if (job?.kind === 'opening') release(job.request);
    };
  }, []);

  useLayoutEffect(() => {
    const node = body.current;
    if (!node) return;
    node.scrollTop = 0;
    const entries = node.querySelectorAll<HTMLButtonElement>('[data-saved-row]');
    const entry = entries.item(Math.min(index.current, entries.length - 1));
    (entry ?? node).focus({ preventScroll: true });
    entry?.scrollIntoView?.({ block: 'nearest' });
    if (!save || busy) return;
    const measure = () => setReady(atEnd());
    measure();
    if (typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(measure);
    observer.observe(node);
    return () => observer.disconnect();
  }, [rows, review, busy, save, message]);

  const title = save ? save.previous ? 'Replace saved copy?' : 'Save side conversation?'
    : review ? review.action === 'delete' ? 'Delete saved copy?' : 'Discard this draft?' : 'Saved questions';
  return (
    <>
      <header>
        <h3 id="aside-title">{title}</h3>
        <button type="button" tabIndex={0} className="icon-button" disabled={writing} onClick={onClose} aria-label="Close side question">
          <X size={16} aria-hidden="true" />
        </button>
      </header>
      <div className="aside-body" ref={body} tabIndex={0} role="region" aria-label={title}
        onScroll={() => { if (save) setReady(atEnd()); }}>
        {message && <p className="aside-error" role="alert">{message}</p>}
        {busy ? <p role="status">{busy === 'listing' ? 'Loading saved questions…' : busy === 'opening' ?
          'Opening saved question…' : busy === 'saving' ? 'Saving locally…' : 'Deleting local copy…'}</p> : save ? (
          <>
            <p>Save up to the last six exchanges on this device with the current chat.
              Saving sends nothing to the model. Deleting the chat also deletes its saved questions.</p>
            {save.previous && <p><strong>This replaces the previous local copy.</strong> Only the exchanges below will remain.</p>}
            {save.trimmed && <p>Earlier exchanges will be left out.</p>}
            <ol className="aside-save-pairs">
              {save.pairs.map((pair, i) => (
                <li key={i}>
                  <strong>Question {i + 1}</strong>
                  <SidePrompt text={pair.question} review label={'Question ' + (i + 1)}
                    current={() => owns() && !work.current} />
                  <SideLiteral primary={i === 0} label={'Answer ' + (i + 1)} text={pair.answer}
                    current={() => owns() && !work.current} />
                </li>
              ))}
            </ol>
          </>
        ) : review ? (
          <>
            <p>{review.action === 'delete'
              ? 'Permanently remove this local side conversation from this chat? This cannot be undone.'
              : 'Opening this conversation will discard the current side question draft.'}</p>
            {review.row.first_question === null ? <p>Question hidden</p> :
              <SidePrompt review text={review.row.first_question} current={() => owns() && !work.current} />}
            <p>Saved question {rows.indexOf(review.row) + 1} · {details(review.row)}</p>
          </>
        ) : rows.length ? (
          <>
            <p>Saved on this device with this chat. Open a conversation or press Ctrl+D to review deletion.</p>
            <ol className="aside-saved-list">
              {rows.map((row, i) => (
                <li key={row.key.id} onKeyDown={event => {
                  if (event.defaultPrevented || !event.ctrlKey || event.metaKey || event.shiftKey || event.altKey ||
                      event.key.toLowerCase() !== 'd' || event.nativeEvent.isComposing ||
                      event.nativeEvent.keyCode === 229 || event.getModifierState('AltGraph')) return;
                  event.preventDefault();
                  event.stopPropagation();
                  if (!event.repeat && event.target === document.activeElement) choose('delete', row);
                }}>
                  <button type="button" tabIndex={0} className="button aside-saved-open" disabled={!row.count}
                    data-saved-row={row.count ? '' : undefined} onClick={() => choose('open', row)}>
                    <span dir="auto">{row.first_question ?? 'Question hidden'}</span>
                    <small>{i + 1} · {details(row)}</small>
                  </button>
                  <button type="button" tabIndex={0} className="icon-button" data-saved-row={!row.count ? '' : undefined}
                    aria-label={'Delete saved question ' + (i + 1)} aria-keyshortcuts="Control+D"
                    title="Review deletion (Ctrl+D)" onClick={() => choose('delete', row)}>
                    <Trash2 size={15} aria-hidden="true" />
                  </button>
                </li>
              ))}
            </ol>
          </>
        ) : !message && <p>No saved questions for this chat.</p>}
      </div>
      <footer>
        {!busy && !review && !save && <button type="button" tabIndex={0} className="button" onClick={list}>Refresh</button>}
        <button type="button" tabIndex={0} className="button" disabled={writing} onClick={leave}>
          {review || save || busy === 'opening' ? 'Cancel' : 'Back'}
        </button>
        {save && !busy && <button type="button" tabIndex={0} className="button button-primary" disabled={!ready} onClick={keep}>
          {!ready ? 'Scroll to review' : save.previous ? 'Replace saved copy' : 'Save locally'}
        </button>}
        {review && !busy && (review.action === 'delete' ?
          <button type="button" tabIndex={0} className="button button-danger" onClick={() => remove(review.row)}>Delete copy</button> :
          <button type="button" tabIndex={0} className="button button-primary" onClick={() => open(review.row)}>Discard and open</button>)}
      </footer>
    </>
  );
}
