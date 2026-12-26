import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { getContextMenuRequest } from './ContextMenu';
import { reviewCommentLineLabel } from '../lib/reviewComments';
import { REVIEW_SOURCE_LABELS, reviewUsesBase } from '../lib/review';
import { belongsTo, canResume, restoreDraft, type ReviewDraft, type ReviewDraftFrame } from '../lib/reviewDrafts';
import type { ReviewOwner } from '../lib/reviewFileMemory';
import type { ReviewComposerState } from '../lib/reviewDraftUndo';

interface Props {
  entries: readonly ReviewDraft[];
  owner: ReviewOwner;
  frame: ReviewDraftFrame | null;
  onResume: (draft: ReviewDraft, editor: ReviewComposerState) => void;
  onDiscard: (draft: ReviewDraft) => void;
}

function label(row: ReviewDraft) {
  const source = row.single ? 'One file' : REVIEW_SOURCE_LABELS[row.source];
  const action = { new: 'Comment', edit: 'Edit', reply: 'Reply' }[row.mode];
  return [action, row.base ? source + ' vs ' + row.base : source,
    row.whitespace ? 'Ignore whitespace' : null, reviewCommentLineLabel(row)].filter(Boolean).join(' · ');
}

export function ReviewDraftTray({ entries, owner, frame, onResume, onDiscard }: Props) {
  const rows = useMemo(() => entries.filter(row => belongsTo(row, owner)), [entries, owner]);
  const [choice, choose] = useState<ReviewDraft | null>(null);
  const row = (choice && rows.includes(choice) ? choice : null) ?? rows.find(item =>
    item.path === frame?.file.path && item.source === frame.view.source && item.single === frame.single &&
    item.whitespace === frame.view.whitespace &&
    (!reviewUsesBase(item.source) || item.base === frame.review.base)) ?? rows[0];
  const identity = useMemo(() => ({}), [row, frame]);
  const [match, setMatch] = useState<{ identity: object; current: boolean } | null>(null);
  const [shown, show] = useState<ReviewDraft | null>(null);
  const [discard, confirm] = useState<ReviewDraft | null>(null);
  const toggle = useRef<HTMLButtonElement>(null);
  const keep = useRef<HTMLButtonElement>(null);
  const text = useRef<HTMLTextAreaElement>(null);
  const preview = !!row && shown === row;
  const confirming = preview && discard === row;

  useLayoutEffect(() => {
    show(null);
    confirm(null);
  }, [owner]);

  useLayoutEffect(() => {
    if (confirming) keep.current?.focus();
  }, [confirming]);

  useEffect(() => {
    if (!row || !frame) return;
    let live = true;
    void canResume(row, frame).then(current => {
      if (live) setMatch({ identity, current });
    });
    return () => { live = false; };
  }, [row, frame, identity]);

  if (!row) return null;
  const checked = match?.identity === identity;
  const resume = () => {
    if (!checked || !match.current || !frame || getContextMenuRequest() ||
        document.querySelector('[aria-modal="true"], dialog[open]')) return;
    const editor = restoreDraft(row, frame);
    if (!editor) {
      setMatch({ identity, current: false });
      show(row);
      return;
    }
    onResume(row, editor);
  };

  function close() {
    show(null);
    confirm(null);
    toggle.current?.focus();
  }

  return <section className="review-parked" data-review-comment-ui aria-label="Unfinished review comments"
    onKeyDown={event => {
      if (event.key === 'Escape' && preview && !event.nativeEvent.isComposing && event.keyCode !== 229) {
        event.preventDefault();
        event.stopPropagation();
        if (!event.repeat) close();
      } else if (event.key === 'Enter' && event.repeat && event.target instanceof HTMLButtonElement) {
        event.preventDefault();
      }
    }}>
    <div className="review-parked-heading">
      <span>{rows.length === 1 ? 'Unfinished' : rows.length + ' drafts'}</span>
      {rows.length === 1 ? <span className="review-parked-label" title={label(row)}>{label(row)}</span> :
        <select aria-label="Choose unfinished comment" value={rows.indexOf(row)} title={label(row)}
          onChange={event => {
            choose(rows[event.currentTarget.selectedIndex] ?? null);
            show(null);
            confirm(null);
          }}>
          {rows.map((item, i) => <option key={i} value={i}>{i + 1}. {label(item)}</option>)}
        </select>}
      <div className="review-parked-actions">
        {checked && match.current && <button type="button" className="button button-quiet" onClick={resume}
          aria-label="Resume unfinished comment">Resume</button>}
        <button type="button" className="button button-quiet" ref={toggle}
          aria-expanded={preview} aria-label="Show draft text" onClick={() => preview ? close() : show(row)}>
          {preview ? 'Hide' : 'Text'}
        </button>
      </div>
    </div>
    {preview && <>
      <span className="review-parked-detail" role="status">
        {label(row)}. Kept in this window only.
        {(!frame || (checked && !match.current)) &&
          ' To resume, open the same file and comparison. If the diff or thread changed, copy your text below.'}
      </span>
      <textarea ref={text} className="review-comment-input" rows={3} value={row.body} readOnly
        aria-label="Unfinished comment text" />
      <div className="review-parked-actions">
        {confirming ? <>
          <button type="button" className="button button-quiet" ref={keep} onClick={() => confirm(null)}>Keep draft</button>
          <button type="button" className="button button-danger"
            onClick={event => { if (event.detail < 2) onDiscard(row); }}>Confirm discard</button>
        </> : <>
          <button type="button" className="button button-quiet"
            onClick={() => { text.current?.focus(); text.current?.select(); }}>Select text</button>
          <button type="button" className="button button-quiet" onClick={() => confirm(row)}>Discard…</button>
        </>}
      </div>
    </>}
  </section>;
}
