import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { Check, ChevronDown, ChevronUp, Copy } from 'lucide-react';
import { formatImageSize } from '../lib/attachments';
import { useButtonCopy } from '../lib/copyAction';
import { MAX_DRAFT_LENGTH } from '../lib/drafts';

function CopyText({ text, owner }: { text: string; owner: object }) {
  const button = useRef<HTMLButtonElement>(null);
  const [result, setResult] = useState<'Copied' | 'Copy failed' | null>(null);
  const copy = useButtonCopy(owner, text);
  useLayoutEffect(() => setResult(null), [owner, text]);
  useEffect(() => {
    if (!result) return;
    const timer = setTimeout(() => setResult(null), 2000);
    return () => clearTimeout(timer);
  }, [result]);
  return <button type="button" className="button button-quiet" ref={button} title="Copy full text"
    aria-label={result ?? 'Copy full text'} onClick={event => {
      const target = event.currentTarget;
      // Settle AttachmentContext's WebKit pointer focus before capturing
      // the copy owner. Escape still belongs to the same preview.
      const preview = target.closest('.composer-context-preview')?.querySelector('pre');
      if (preview && document.activeElement?.contains(preview)) preview.focus({ preventScroll: true });
      // Focus can stay on the field while its selection changes, including
      // when copying a pasted attachment beside an unrelated draft.
      const field = target.form?.querySelector<HTMLTextAreaElement>('.composer-input');
      const start = field?.selectionStart, end = field?.selectionEnd, direction = field?.selectionDirection;
      const current = () => target === button.current && (!field || (field.isConnected &&
        field.selectionStart === start && field.selectionEnd === end && field.selectionDirection === direction));
      setResult(null);
      void copy(target, text, current, ok => setResult(ok ? 'Copied' : 'Copy failed'));
    }}>
    {result === 'Copied' ? <Check size={14} /> : <Copy size={14} />}
    <span role="status">{result ?? 'Copy'}</span>
  </button>;
}

export function ComposerDraftSize({ owner, id, info, value, expanded, toggle }: {
  owner: object;
  id: string;
  info: { lines: number; bytes: number };
  value: string;
  expanded: boolean;
  toggle: () => void;
}) {
  return <div className="composer-text-tools">
    <small id={id}>
      {value.length > MAX_DRAFT_LENGTH
        ? 'Over 50,000 characters. Changes won’t be saved or queued.'
        : (info.lines > 1 ? info.lines + ' lines · ' : '') + formatImageSize(info.bytes)}
    </small>
    <CopyText text={value} owner={owner} />
    <button type="button" className="button button-quiet" aria-expanded={expanded} aria-controls={id + '-field'}
      onClick={toggle}>
      {expanded ? <ChevronDown size={14} /> : <ChevronUp size={14} />}
      {expanded ? 'Collapse' : 'Expand'}
    </button>
  </div>;
}

export function PastedTextTools({ owner, text, disabled, linked, insert }: {
  owner: object;
  text: string;
  disabled: boolean;
  linked: boolean;
  insert: () => void;
}) {
  return <div className="composer-text-tools" data-quote-ignore="true">
    <small>{linked
      ? 'Sends the full text as an attachment. Remove its @ mentions to insert it inline.'
      : 'Sends the full text as an attachment. Inline prompts over 50,000 characters aren’t saved.'}</small>
    <CopyText text={text} owner={owner} />
    <button type="button" className="button button-quiet" disabled={disabled || linked} onClick={insert}
      title="Replace the current selection or insert at the cursor">Insert inline</button>
  </div>;
}
